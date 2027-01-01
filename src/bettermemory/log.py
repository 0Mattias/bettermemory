"""The hash-chained log of a bettermemory 9 store.

Every mutation of the store and every telemetry event is one row of the
``log`` table. Each row carries a MAC over its own fields and the MAC of
the row before it, so the log is a chain: editing a row, inserting one
without the key, or removing one from the middle breaks it. The key is
32 random bytes kept OUTSIDE the store, in the user's config directory,
and the store holds only the key's SHA-256 fingerprint; an editor with
sqlite3 and the file has nothing to sign with. A head checkpoint beside
the key records the last row's seq and MAC, so a deleted tail, which the
chain alone cannot see, is caught by comparing the two.

What this module owns:

* the MAC primitive (``compute_mac``) and the canonical payload text it
  is computed over;
* the key ring: the current key, retired keys, the head checkpoint
  (``KeyRing``);
* appending a row inside a caller's transaction (``append_row``);
* verifying the chain, its segments and the head (``verify_chain``).

What it does not own: the meaning of a row. The store
(``bettermemory.store``) decides which kinds are mutations, folds
them back into tables, and merges that fold with the chain report.

Segments. A store opened without its key keeps working: the store
writes a fresh key and appends a ``rekey`` row naming the old and the
new fingerprints, MAC'd with the new key. Verification splits the chain
at those rows and verifies each segment with the key its fingerprint
names, current or retired; a segment whose key is absent is reported as
unverifiable, never guessed at.

Held and foreign segments. A segment is *held* when this machine's key
ring has its key. The segments before the first held one are the
documented case of a store copied here without its key: their rows were
signed somewhere else, before this machine first signed the store. A
segment whose key is not held and that comes AFTER a held one is
*foreign*: a ``rekey`` row nobody here wrote, appended to history this
machine signed. Writing one needs only the store file, never the key,
so its existence is evidence of tampering, and ``verify_chain`` reports
it as ``foreign_segment`` (``chain_segments`` gives the store the same
map for its reads). The names a ``rekey`` row carries are not
authenticated until the row's own MAC is checked, and the leading
segment's name is one its own key never signed: the first ``rekey``
row's ``old_fingerprint`` (MAC'd, if at all, by the next segment's key)
or the store's meta. So a leading segment whose named key is not held is
also tried against every key the ring holds, by its first row's MAC: a
forged first ``rekey`` row alone cannot rename this machine's own history
into the copied-store case.

The origin anchor. That check reads the log, and an editor of the file
can also rewrite the row that opens this machine's history (seq 1, or
this machine's first ``rekey`` row) so that no held key verifies it; the
history and every segment after it would then look like a copied store's,
whose rows keep their labels. So where this machine's history begins is
recorded OUTSIDE the store, in the key ring beside the key and the head:
``<store_id>.origin`` holds the seq and the MAC column of the first row
this machine's key ring signed for the store, and the fingerprint of the
key that signed it (`KeyRing.write_origin`). The store writes it once, at
`Store.create` (seq 1) or when it takes over a store copied here (the
``rekey`` row its opener writes), and on a store from before the anchor
existed at its first writing open, as the first row of the earliest
segment this machine holds (trust on first use: an edit made before that
open is not caught by the anchor). Once written it never moves, a lost
key included (only a restore puts a bundle's back, on the record:
`KeyRing.replace_origin`); an anchor written before anchors named their
key gains that name, and nothing else, at the first writing open that
finds its row verifying (`KeyRing.name_origin_key`).
Every check of the segments checks the anchor first (`check_origin`): the
row at its seq must exist, carry its MAC, and verify under a key the ring
holds. When it does, a segment whose key is not held is *leading* only
when it ends before that seq, and *foreign* otherwise, whatever came
before it. When the row is gone or carries another MAC, or when the key
the anchor names is still held and does not verify it (the row was
rewritten under its own MAC), ``verify_chain`` reports
``origin_mismatch``, and since the split between leading and foreign can
no longer be trusted, the store's reads treat every segment whose key is
not held as foreign. When the row carries the anchor's MAC and the key
that signed it is no longer held (its file was lost: an editor of the
store file cannot remove it), nothing here can say whether the row is
still the one signed, which is ``unverifiable``, not a verdict: the split
falls back to the rule without an anchor, and putting the key back makes
the anchor hold again. A store with no anchor keeps the rule above.
Copying a store file over this machine's copy again, from the machine it
came from, changes the history at the anchor and reads as
``origin_mismatch`` too: `bettermemory log accept-history --yes`
(`key_lifecycle.accept_history`) accepts the replaced history on the
record, and trusts the file again on purpose.

Erased rows. `Store.forget` replaces the payload of the rows that carried
what a forgotten memory said, and leaves every other field, the MAC
included, as it was. The chain still links, because a row is chained to
the MAC before it and not to the payload, and an anchor taken earlier
(`bettermemory log anchor`) still holds, because it is taken over MACs. The
row's own MAC no longer verifies, since the payload it covered is gone, so
an ``erased`` control row, signed like every row and appended in the same
transaction, names each such row's seq, its MAC and the SHA-256 of the
payload that replaced the old one. A verifier takes a row an ``erased`` row
names on those terms and no others (`row_stands`): the row must carry that
MAC and that payload, and the ``erased`` row must itself verify under a key
this machine holds and come later in the log. So nobody without the key can
pass an edit off as an erasure, and a row whose old payload is put back
reads as ``mac_mismatch`` too. The MAC that stays is a keyed hash of the old
row: it says nothing to a reader of the file, and somebody who also holds
the key can use it to test a guess at the exact old text.

Emptied rows. What the hooks and the searches write down is read back for
weeks, not for years, and is most of an old log. `store_usage` replaces the
payload of such rows too, with the same `ERASED_PAYLOAD`, and an ``emptied``
control row vouches for them a block at a time: the kinds it emptied, and for
each block its first seq, its last seq and the SHA-256 of all that is left of
the block's rows of those kinds (`block_sha256`). A row of a block stands when
the block has that digest and the row that payload, on the terms an ``erased``
row sets otherwise.

The store binding. The key ring is found by the store id, a value the
store file carries, so two store files with one id (a copy of the store
in another directory, or a file made to borrow a known id) share one key
ring, one head and one anchor. ``<store_id>.path`` names the one store
file the ring belongs to (`KeyRing.bind_store`), and no opener rekeys or
writes for a second file while the bound one is still there holding that
id, or cannot be read to tell (`Store.open`). Only a restore binds the
ring to the file it restored whatever the binding said, on the record, as
it puts back the head and the anchor (`KeyRing.rebind_store`).

Not defended: an attacker holding the user's own key and config
directory. The design keeps the two apart from the store file so that
copying, syncing or editing the store never carries the key with it.
"""

from __future__ import annotations

from .native_text import utf8_text

import bisect
import contextlib
import dataclasses
import errno
import functools
import glob
import hashlib
import hmac
import json
import logging
import os
import re
import secrets
import sqlite3
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from types import MappingProxyType
from typing import TYPE_CHECKING, Any, NamedTuple

from ._fsutil import (
    atomic_write_bytes,
    ensure_owner_only_dir,
    flock_excl,
    read_bytes_retrying,
    replace_atomic,
)
from ._paths import app_folder
from .time_utils import isoformat_utc

if TYPE_CHECKING:
    from .store import Store

log = logging.getLogger("bettermemory.log")

# The prev_mac of the first row: 32 zero bytes, hex.
GENESIS_MAC = "00" * 32
KEY_BYTES = 32

# Control rows. `store_created` is seq 1 of every store; `rekey` marks a
# key change and starts a new segment; `migrate_v8` opens a migration
# from a v8 directory and carries what it imported. None is a mutation
# of a table, and none is telemetry. The migration row is not named
# `migrate` because v8 had a telemetry kind of that name (the origin
# backfill), and imported events keep their kinds.
#
# The capture rows are control rows too, so a capture batch is on the log
# with telemetry off: `capture_open` when the daemon asks the chat model
# to save a stretch, `capture_member` for each write the batch's token
# committed (written with the memory, so an interrupted batch is still
# undoable), `capture_close` when the batch settles, with the transcript
# offset it captured to, `capture_undo` when the owner reverts one, and
# `capture_relations` when the model answers the relations its writes left
# pending. Everything capture keeps across a restart is read back from these.
STORE_CREATED = "store_created"
REKEY = "rekey"
MIGRATE_V8 = "migrate_v8"
CAPTURE_OPEN = "capture_open"
CAPTURE_MEMBER = "capture_member"
CAPTURE_CLOSE = "capture_close"
CAPTURE_UNDO = "capture_undo"
CAPTURE_RELATIONS = "capture_relations"
CAPTURE_KINDS = frozenset(
    {CAPTURE_OPEN, CAPTURE_MEMBER, CAPTURE_CLOSE, CAPTURE_UNDO, CAPTURE_RELATIONS}
)
CONTROL_KINDS = frozenset({STORE_CREATED, REKEY, MIGRATE_V8}) | CAPTURE_KINDS
# `index_rebuilt` (ENG-100): the store's search index was spelled again.
# Its payload names why (`tokenizer`, an open that found the index spelled
# by another tokenizer than this build's; `repair`, `bettermemory index
# rebuild`), the tokenizer fingerprints before and after, and how many
# memories it re-spelled (`store_index.rebuild_index`). It changes no record.
INDEX_REBUILT = "index_rebuilt"
CONTROL_KINDS = CONTROL_KINDS | {INDEX_REBUILT}

# `store_restored`: `backup restore` put the store back to a bundle's
# snapshot. The restore appends it to the restored log, under the key it
# made current, with what its record keeps (`backup.restore_bundle`).
STORE_RESTORED = "store_restored"

# `history_accepted`: `bettermemory log accept-history --yes` (ENG-106)
# accepted the store file's history as it stands. The anchor, head and
# binding it replaced and the ones it set, and the log's end before, are
# the row's payload, as its record entry names them
# (`key_lifecycle.accept_history`).
HISTORY_ACCEPTED = "history_accepted"

# The rows that say a store's history was replaced, one contract for
# both: `store_restored`, and `history_accepted` (`bettermemory log
# accept-history --yes`, ENG-106: the store file's history accepted as
# it stands). Each is appended by `append_history_replaced` and carries
# its entry in the record beside the head (`backup.restore_record_path`),
# whose entries name their kind and row (`history_replaced_kind`,
# `history_replaced_row`). `log export`, `log verify` and `memory
# history` read both: the noun each says it with, and the action
# `memory history` shows.
HISTORY_REPLACED: Mapping[str, tuple[str, str]] = MappingProxyType(
    {
        STORE_RESTORED: ("a restore", "rewound"),
        HISTORY_ACCEPTED: ("an accepted history", "accepted"),
    }
)
CONTROL_KINDS = CONTROL_KINDS | frozenset(HISTORY_REPLACED)

# The key ring's own rows (ENG-106), control rows too, signed with the
# store's key like every row: `key_imported` when `bettermemory key import`
# files keys back into the ring, `key_adopted` when `bettermemory key
# adopt` binds the ring to the store file it runs on. Each names what the
# ring held before and after. `key rotate` writes a `rekey` row, the one
# kind the chain's segments split at.
KEY_IMPORTED = "key_imported"
KEY_ADOPTED = "key_adopted"
CONTROL_KINDS = CONTROL_KINDS | frozenset({KEY_IMPORTED, KEY_ADOPTED})

# `erased`: `Store.forget` took what named memories said out of the log.
# Its payload is ``{"ids": [...], "rows": [[seq, mac, sha256], ...]}``: the
# records forgotten, and each row whose payload was replaced, by its seq,
# the MAC it keeps and the SHA-256 of the payload that stands there now
# (the module docstring, "Erased rows").
ERASED = "erased"
CONTROL_KINDS = CONTROL_KINDS | {ERASED}

# `emptied`: `store_usage.empty_old` took the payloads of old usage rows, and
# of puts that repeat a memory's text, out of the log. Its payload is
# ``{"blocks": [[first, last, sha256], ...], "kinds": [...], "repeats":
# [[seq, mac], ...]}`` (the module docstring, "Emptied rows").
EMPTIED = "emptied"
CONTROL_KINDS = CONTROL_KINDS | {EMPTIED}

# What an erased row's payload becomes when nothing in it outlives the
# record it was about.
ERASED_PAYLOAD = '{"erased":true}'

# A retired key is filed under the first characters of its fingerprint.
_RETIRED_PREFIX_CHARS = 16

#: The one shape of a store id: 16 random bytes in hex, what
#: `Store.create` writes as meta's ``store_id``. The key ring names every
#: file after the id (`KeyRing`), and meta is only what the store file
#: says, so a ring is built for no other shape: an id holding a separator,
#: ``..`` or a glob would have the ring read and write keys, the head and
#: the binding wherever the id points, and its retired-key glob walk from
#: there. ``store_schema._STORE_ID_PATTERN``, which `Store.open` refuses a store
#: by, must equal this one; a test pins the two together.
STORE_ID_PATTERN = re.compile(r"[0-9a-f]{32}")

# A segment whose key this machine does not hold, after one whose key it
# does (see the module docstring): rows appended without the key to
# history this machine signed.
FOREIGN_SEGMENT = "foreign_segment"

# The origin anchor (the module docstring) names a row the log no longer
# holds, a row whose MAC column changed, or a row no key this machine
# holds verifies: the history where this machine's own rows begin was
# rewritten, so which segments are leading cannot be read off the log.
ORIGIN_MISMATCH = "origin_mismatch"

# Problems that mean the log was changed by something other than the
# store. Anything else in a report is a warning or a gap in what can be
# checked, never a verdict.
TAMPER_PROBLEMS = frozenset(
    {
        "mac_mismatch",
        "chain_break",
        "seq_gap",
        "final_key_mismatch",
        FOREIGN_SEGMENT,
        ORIGIN_MISMATCH,
    }
)

# What a check of the origin anchor finds (`check_origin`). ``absent``:
# no anchor, which is a store from before the anchor existed or one only
# ever opened for reading here, and is no finding. ``unverifiable``: the
# row is there with the anchor's MAC, but no key the ring holds verifies
# it and the key that signed it is not among them (the ring holds no key
# at all, or the anchor names a key whose file is gone). ``mismatch`` is
# the tamper finding.
ORIGIN_OK = "ok"
ORIGIN_ABSENT = "absent"
ORIGIN_MISMATCHED = "mismatch"
ORIGIN_UNVERIFIABLE = "unverifiable"

# The kind a problem about the anchor carries in a report: it names what
# was checked, as `anchor_mismatch` names the anchor, since the row it
# points at may be gone.
ORIGIN_KIND = "origin"

_HEX_MAC = re.compile(r"[0-9a-f]{64}")

# The largest seq SQLite's INTEGER holds. An anchor past it names no row
# the log can hold, and binding it to a query raises OverflowError, so it
# reads as no anchor (`parse_origin`) rather than failing every read.
MAX_SEQ = 2**63 - 1


def canonical_payload(payload: Mapping[str, Any]) -> str:
    """The one JSON text a payload has: sorted keys, no whitespace,
    unicode kept. The MAC is computed over this text and the text is what
    the row stores, so a verifier never re-serialises anything."""
    return utf8_text(
        json.dumps(
            payload,
            sort_keys=True,
            separators=(",", ":"),
            ensure_ascii=False,
            default=str,
        )
    )


def fingerprint(key: bytes) -> str:
    return hashlib.sha256(key).hexdigest()


_FINGERPRINT = re.compile(r"[0-9a-f]{64}\Z")


def is_fingerprint(text: object) -> bool:
    """Is ``text`` spelled as `fingerprint` spells one: 64 lowercase hex
    digits? A name a log row or a store's meta gives is read from data
    another party may have written; one that is not a fingerprint names
    no key, and is never made into a file name."""
    return isinstance(text, str) and _FINGERPRINT.match(text) is not None


def _utcnow_iso() -> str:
    return isoformat_utc(datetime.now(timezone.utc))


def compute_mac(
    key: bytes,
    *,
    seq: int,
    ts: str,
    session: str | None,
    kind: str,
    payload: str,
    prev_mac: str,
) -> str:
    """HMAC-SHA256 over the row's fields, each length-prefixed so no two
    field boundaries can be confused. A missing session is encoded as its
    own value, distinct from an empty string."""
    fields: list[bytes] = []
    for part in (str(seq), ts, session, kind, payload, prev_mac):
        if part is None:
            fields.append(b"\x00")
            continue
        # A lone surrogate stands for a byte that is no text
        # (`read_snapshot`); no row was ever signed over one.
        data = part.encode("utf-8", errors="surrogatepass")
        fields += (b"\x01", len(data).to_bytes(8, "big"), data)
    return hmac.digest(key, b"".join(fields), "sha256").hex()


def default_keys_dir() -> Path:
    """Where keys and heads live: the user's config directory, never the
    store. Patched by tests; the store honours ``BETTERMEMORY_KEYS_DIR``
    ahead of it (`store_schema.resolve_keys_dir`), and the CLI takes that."""
    return app_folder("config") / "keys"


@dataclass(frozen=True)
class Head:
    """The head checkpoint: the last row the store wrote, as seen from
    outside the store."""

    seq: int
    mac: str
    ts: str


@dataclass(frozen=True)
class HistoryOrigin:
    """The origin anchor: where this machine's history of a store begins,
    as the seq and the MAC column of the first row its key ring signed
    (the module docstring). Kept beside the key, outside the store, so an
    editor of the store file cannot move it.

    ``key_fingerprint`` names the key that signed that row: what tells a
    row rewritten under its own MAC (the key is still held and does not
    verify it, a mismatch) from a row whose key was lost (no held key can
    say, ``unverifiable``). None on an anchor written before anchors named
    their key, which reads as it did then. It is evidence about the row,
    not where the anchor is, so two anchors at the same seq and MAC are
    equal whatever key they name."""

    seq: int
    mac: str
    key_fingerprint: str | None = field(default=None, compare=False)

    def to_dict(self) -> dict[str, Any]:
        """``{"seq", "mac", "key_fingerprint"?}``: the key only when the
        anchor names one, so an anchor from before reads back as it was
        written."""
        out: dict[str, Any] = {"seq": self.seq, "mac": self.mac}
        if self.key_fingerprint is not None:
            out["key_fingerprint"] = self.key_fingerprint
        return out


#: What reading a document raises that does not hold what it should: not
#: UTF-8, not JSON, nested deeper than the parser goes, another shape, or a
#: number that is no integer. It is read as none, so one damaged file or row
#: never keeps a store from opening.
_NOT_ONE = (ValueError, KeyError, TypeError, OverflowError, RecursionError)


def parse_origin(raw: Any) -> HistoryOrigin | None:
    """The anchor ``raw`` describes, or None when it is not one: an object
    with a positive integer ``seq`` that SQLite can hold and a ``mac`` of
    64 lowercase hex characters, the shape `compute_mac` gives. Anything
    else is read as no anchor, as an unreadable head is read as no head.
    An optional ``key_fingerprint`` of the same shape names the key that
    signed the row; one of any other shape is read as no name, which is
    the stricter reading (`_check_origin`), not as no anchor."""
    if not isinstance(raw, dict):
        return None
    seq, mac = raw.get("seq"), raw.get("mac")
    if not isinstance(seq, int) or isinstance(seq, bool) or not 1 <= seq <= MAX_SEQ:
        return None
    if not isinstance(mac, str) or _HEX_MAC.fullmatch(mac) is None:
        return None
    named = raw.get("key_fingerprint")
    if not isinstance(named, str) or _HEX_MAC.fullmatch(named) is None:
        named = None
    return HistoryOrigin(seq=seq, mac=mac, key_fingerprint=named)


class KeyUnreadableError(OSError):
    """The current key file is there and cannot be read (a permission, a
    directory where the file should be, an I/O error, a symbolic link to a
    file that is not there). Never read as a missing key: the owner's
    opener replaces a missing key and rekeys the log, which a failure that
    passes in a moment must not lead to (`KeyRing.load_current`). ``path``
    is the key file and ``reason`` what the read said, or ``reason`` when
    the caller knows better."""

    def __init__(
        self, path: Path, cause: OSError, *, reason: str | None = None
    ) -> None:
        if reason is None:
            reason = cause.strerror or str(cause) or type(cause).__name__
        self.message = (
            f"the key file {path} is there and cannot be read ({reason}); "
            "the store is not rekeyed over it"
        )
        super().__init__(cause.errno, self.message)
        self.path = path
        self.reason = reason

    def __str__(self) -> str:
        return self.message


class StoreBinding(NamedTuple):
    """What binding a key ring to a store file found (`KeyRing.bind_store`).
    ``previous`` is the store file the ring was bound to before, None when
    it was bound to none (or its binding did not read as one); ``elsewhere``
    is true when ``previous`` is another file that still holds the store,
    and nothing was written; ``written`` is true when the binding now names
    the file asked, written by this call."""

    previous: Path | None
    elsewhere: bool
    written: bool


def _link_target(path: Path) -> str:
    """What the symbolic link ``path`` names, as the user spelled it: on
    Windows `os.readlink` gives an absolute target with the verbatim
    prefix (``\\\\?\\C:\\keys``, ``\\\\?\\UNC\\server\\share``), which no
    message should carry."""
    target = os.readlink(path)
    if target.startswith("\\\\?\\UNC\\"):
        return "\\\\" + target[8:]
    return target.removeprefix("\\\\?\\")


def _dangling_link(path: Path) -> str | None:
    """Why ``path`` is there and cannot be read when it is a symbolic link
    to nothing (a key or a key directory kept on a volume that is not
    mounted right now), else None."""
    try:
        if not os.path.islink(path) or os.path.exists(path):
            return None
        target = _link_target(path)
    except (OSError, ValueError):
        return None
    return f"it is a symbolic link to {target}, which is not there"


def _same_file(a: Path, b: Path) -> bool:
    """Do two paths name one file: the same spelling, or `os.path.samefile`
    (a symlink, a case spelling on a filesystem that ignores case)? A path
    that cannot be looked up names no file this one is."""
    if a == b:
        return True
    try:
        return os.path.samefile(a, b)
    except (OSError, ValueError):
        return False


def is_cut_short(held: bytes) -> bool:
    """Whether what a key file holds is less than a key: a write that a full
    disk or a kill stopped (`store_keys.write_key_once` made the name first
    and wrote after). Such a file holds no key, so nothing is lost by
    writing one over it; read as another key, it kept the one that belongs
    there out for good."""
    return len(held) < KEY_BYTES


@dataclass
class KeyRing:
    """One store's keys, head checkpoint and origin anchor under
    ``keys_dir``.

    Files: ``<store_id>.key`` (the current key), ``<store_id>.<prefix>.key``
    (a retired key, by fingerprint prefix), ``<store_id>.head``,
    ``<store_id>.origin`` and ``<store_id>.path`` (the store file the ring
    is bound to).
    """

    keys_dir: Path
    store_id: str

    def __post_init__(self) -> None:
        """Refuse an id of any shape but `STORE_ID_PATTERN`'s, with
        ValueError: every path the ring reads or writes is the keys
        directory joined with the id, so no ring may hold an id that
        steers one out of it."""
        self.keys_dir = Path(self.keys_dir)
        if not isinstance(self.store_id, str) or not STORE_ID_PATTERN.fullmatch(
            self.store_id
        ):
            raise ValueError(
                f"not a store id: {str(self.store_id)[:40]!r}; a store id is 32 "
                "lowercase hex digits, and the key ring names its files after it"
            )

    def current_path(self) -> Path:
        return self.keys_dir / f"{self.store_id}.key"

    def head_path(self) -> Path:
        return self.keys_dir / f"{self.store_id}.head"

    def origin_path(self) -> Path:
        return self.keys_dir / f"{self.store_id}.origin"

    def retired_path(self, key_fingerprint: str) -> Path:
        return (
            self.keys_dir
            / f"{self.store_id}.{key_fingerprint[:_RETIRED_PREFIX_CHARS]}.key"
        )

    def pending_path(self) -> Path:
        """Where a key change writes the new key before its commit names it,
        to rename it over the current key file after
        (`store_keys.pending_key_path`)."""
        return self.keys_dir / f"{self.store_id}.key.pending"

    def ensure_dir(self) -> None:
        ensure_owner_only_dir(self.keys_dir, parents=True)

    def create_key(self) -> bytes:
        """Write a fresh current key, owner-only, and return it."""
        return self.create_key_at(self.current_path())

    def create_key_at(self, path: Path) -> bytes:
        """Write a fresh key to ``path`` in the keys directory, owner-only,
        and return it: the current key (`create_key`), or the pending key
        an owner's rekey writes before its commit and renames after it
        (`store_open._open_rekeyed`)."""
        self.ensure_dir()
        key = secrets.token_bytes(KEY_BYTES)
        atomic_write_bytes(path, key, mode_before_rename=0o600)
        return key

    def binding_path(self) -> Path:
        return self.keys_dir / f"{self.store_id}.path"

    def load_current(self) -> bytes | None:
        """The current key, or None when there is no key file. A key file
        that is there and cannot be read raises `KeyUnreadableError`, which
        names it: read as missing, it would have the owner's opener retire
        nothing, write a new key over the store's and rekey the log, for a
        failure (a permission, an I/O error, a network home) that may pass
        in a moment. A caller that only reports on the key catches it.

        Only no entry at all is a missing key. A key file, or a key
        directory, that is a symbolic link to nothing reads as not found
        too, and is the same failure that passes: a key kept on a volume
        that is not mounted yet. Read as missing, the new key would be
        written over the link itself."""
        path = self.current_path()
        try:
            return read_bytes_retrying(path)
        except FileNotFoundError as exc:
            dangling = _dangling_link(path) or _dangling_link(self.keys_dir)
            if dangling is None:
                return None
            raise KeyUnreadableError(path, exc, reason=dangling) from exc
        except OSError as exc:
            raise KeyUnreadableError(path, exc) from exc

    def retire_current(self) -> str | None:
        """Move the current key file aside under its fingerprint, so the
        segment it signed stays verifiable. Returns the fingerprint, or
        None when there was no current key; raises `KeyUnreadableError`
        when the key file cannot be read (`load_current`), or a file at the
        retired name cannot, and FileExistsError when that name holds
        another key: the current key is then left where it is. A file there
        cut short by a write that failed is replaced (`is_cut_short`)."""
        key = self.load_current()
        if key is None:
            return None
        key_fingerprint = fingerprint(key)
        target = self.retired_path(key_fingerprint)
        held = b""
        if target.exists():
            try:
                held = target.read_bytes()
            except OSError as exc:
                raise KeyUnreadableError(target, exc) from exc
        if held == key:
            self.current_path().unlink()
        elif is_cut_short(held):
            replace_atomic(self.current_path(), target)
        else:
            raise FileExistsError(
                errno.EEXIST,
                f"cannot retire key {key_fingerprint[:16]}: its retired name "
                "holds another key",
                str(target),
            )
        return key_fingerprint

    def retired_paths(self) -> list[Path]:
        """The retired key files, ``<store_id>.<prefix>.key``, in file-name
        order; the current key, with no middle part, is not among them. A
        keys directory that cannot be listed holds none."""
        try:
            return sorted(self.keys_dir.glob(f"{glob.escape(self.store_id)}.*.key"))
        except OSError:
            return []

    def key_for_fingerprint(self, key_fingerprint: str) -> bytes | None:
        """The key with this fingerprint, current or retired, or None.

        A name that is not a fingerprint (`is_fingerprint`) matches no
        key, since a key's fingerprint is always one, and no file is
        opened for it: a rekey row in a store from elsewhere could
        otherwise spell a path out of the keys directory in the 16
        characters `retired_path` puts in a file name."""
        if not is_fingerprint(key_fingerprint):
            return None
        return self._read_key(
            key_fingerprint, self.current_path(), self.retired_path(key_fingerprint)
        )

    def key_named_by_log(self, key_fingerprint: str) -> bytes | None:
        """`key_for_fingerprint` for a check of rows the log says this key
        signed. A key change commits the row that names the new key before
        it renames the pending key over the current one, so for a moment
        (or, after a crash, until the next owner's open) the key is only
        there: without it a healthy log reads as one a stranger signed."""
        if not is_fingerprint(key_fingerprint):
            return None
        return self._read_key(
            key_fingerprint,
            self.current_path(),
            self.retired_path(key_fingerprint),
            self.pending_path(),
            # Renamed between the first of these reads and the last.
            self.current_path(),
        )

    def _read_key(self, key_fingerprint: str, *paths: Path) -> bytes | None:
        for path in paths:
            try:
                key = read_bytes_retrying(path)
            except OSError:
                continue
            if fingerprint(key) == key_fingerprint:
                return key
        return None

    def held_keys(self) -> list[bytes]:
        """Every key the ring holds for this store: the current one first,
        then the retired ones in file-name order. What a segment whose
        name the log may give wrongly is tried against (`chain_segments`);
        a key file that cannot be read is skipped."""
        keys: list[bytes] = []
        try:
            current = self.load_current()
        except KeyUnreadableError:
            current = None
        if current is not None:
            keys.append(current)
        for path in self.retired_paths():
            try:
                key = read_bytes_retrying(path)
            except OSError:
                continue
            if key not in keys:
                keys.append(key)
        return keys

    def read_head(self) -> Head | None:
        try:
            raw = json.loads(read_bytes_retrying(self.head_path()).decode("utf-8"))
            return Head(
                seq=int(raw["seq"]), mac=str(raw["mac"]), ts=str(raw.get("ts", ""))
            )
        except (OSError, *_NOT_ONE):
            return None

    def write_head(self, *, seq: int, mac: str) -> None:
        """Record the last row, atomically and only forward: a writer that
        commits second but reaches this call first must not be rewound by
        the one behind it."""
        self.ensure_dir()
        with flock_excl(self.head_path()):
            current = self.read_head()
            if current is not None and current.seq >= seq:
                return
            payload = json.dumps({"seq": seq, "mac": mac, "ts": _utcnow_iso()})
            atomic_write_bytes(
                self.head_path(), payload.encode("utf-8"), mode_before_rename=0o600
            )

    def read_origin(self) -> HistoryOrigin | None:
        """The origin anchor, or None when there is none or the file does
        not read as one (`parse_origin`)."""
        try:
            raw = json.loads(read_bytes_retrying(self.origin_path()).decode("utf-8"))
        except (OSError, *_NOT_ONE):
            return None
        return parse_origin(raw)

    def write_origin(
        self, *, seq: int, mac: str, key_fingerprint: str | None = None
    ) -> bool:
        """Record where this machine's history of the store begins, once:
        when an anchor is already there nothing is written, whatever the
        caller names. ``key_fingerprint`` names the key that signed the
        row (`HistoryOrigin`). Under the anchor's own lock, so two openers
        taking over one store write one anchor; atomic and owner-only from
        the moment it is visible, as the head is. True when written. A
        file that does not parse as an anchor is replaced, as a head that
        does not parse is: it anchors nothing. A file that is there and
        cannot be read raises OSError and stays: read as none, it would be
        written over and the anchor moved, for a failure that may pass in a
        moment (an anchor never moves, the module docstring)."""
        self.ensure_dir()
        with flock_excl(self.origin_path()):
            if self.read_origin() is not None:
                return False
            try:
                read_bytes_retrying(self.origin_path())
            except FileNotFoundError as exc:
                # A link to a volume that is not mounted right now is there.
                dangling = _dangling_link(self.origin_path())
                if dangling is not None:
                    raise FileNotFoundError(
                        errno.ENOENT, dangling, str(self.origin_path())
                    ) from exc
            self._write_origin_file(
                HistoryOrigin(seq=seq, mac=mac, key_fingerprint=key_fingerprint)
            )
        return True

    def name_origin_key(self, origin: HistoryOrigin, key_fingerprint: str) -> bool:
        """Name the key that signed the anchored row on an anchor written
        before anchors named it, and change nothing else: the seq and the
        MAC stay, so the anchor does not move. Under the anchor's lock, and
        only while the anchor there is still ``origin`` and names no key.
        True when written. The caller has seen the key verify the row."""
        self.ensure_dir()
        with flock_excl(self.origin_path()):
            current = self.read_origin()
            if (
                current is None
                or current.key_fingerprint is not None
                or (current.seq, current.mac) != (origin.seq, origin.mac)
            ):
                return False
            self._write_origin_file(
                dataclasses.replace(current, key_fingerprint=key_fingerprint)
            )
        return True

    def replace_origin(self, origin: HistoryOrigin | None) -> HistoryOrigin | None:
        """Install ``origin`` whatever the anchor says now, or remove the
        anchor when ``origin`` is None, and return the one it replaced.
        One caller moves an anchor, on the record: a restore puts back the
        bundle's (`backup.restore_bundle`). The owner's opener never moves
        one, not even after this machine lost the key that signed its row
        (that anchor reads ``unverifiable``, `check_origin`), and nothing
        that only edits the store file reaches this."""
        self.ensure_dir()
        with flock_excl(self.origin_path()):
            before = self.read_origin()
            if origin is None:
                with contextlib.suppress(FileNotFoundError):
                    self.origin_path().unlink()
            else:
                self._write_origin_file(origin)
        return before

    def _write_origin_file(self, origin: HistoryOrigin) -> None:
        payload = json.dumps(origin.to_dict()).encode("utf-8")
        atomic_write_bytes(self.origin_path(), payload, mode_before_rename=0o600)

    def read_binding(self) -> Path | None:
        """The store file this ring is bound to, or None when there is no
        binding or the file does not read as one (an object with a
        non-empty string ``path`` that is absolute), as a head that does
        not parse reads as none.

        A binding file that is there and cannot be read raises OSError:
        read as none, the next writing open would bind the ring to its own
        file over it, for a failure that may pass in a moment, as a key
        file that cannot be read is not a missing key (`load_current`)."""
        try:
            raw = json.loads(read_bytes_retrying(self.binding_path()).decode("utf-8"))
        except FileNotFoundError:
            return None
        except _NOT_ONE:
            # Not UTF-8, or not JSON: what is there is no binding.
            return None
        value = raw.get("path") if isinstance(raw, dict) else None
        if not isinstance(value, str) or not value or "\x00" in value:
            return None
        # Only an absolute path is one: `bind_store` writes it resolved, and
        # a relative one would name a file under whatever directory the
        # opener runs in (a hook runs in the session's project).
        bound = Path(value)
        return bound if bound.is_absolute() else None

    @staticmethod
    def _bound(
        previous: Path | None, resolved: Path, holds_store: Callable[[Path], bool]
    ) -> StoreBinding | None:
        """What a binding to ``previous`` says for the store file
        ``resolved``: None when it is no claim (no binding, or a file that
        no longer holds the store), else the `StoreBinding` it settles."""
        if previous is None:
            return None
        if _same_file(previous, resolved):
            return StoreBinding(previous, False, False)
        if holds_store(previous):
            return StoreBinding(previous, True, False)
        return None

    def bind_store(
        self, store_file: Path, *, holds_store: Callable[[Path], bool]
    ) -> StoreBinding:
        """Bind this ring to the store file ``store_file`` (resolved), the
        owner's opener's claim that the key, the head and the anchor under
        this store id are that file's (the module docstring).

        No binding, or one that does not read: write this file's (trust on
        first use, for a ring from before bindings existed). A binding that
        names this file, in any spelling (`_same_file`): nothing written,
        and nothing locked, which is every open after the first. One that
        names another file: when ``holds_store`` says that file still holds
        this store (the caller reads its id), nothing is written and
        ``elsewhere`` is true, so the caller opens this file without
        writing; otherwise the bound store was moved, deleted or replaced,
        and the binding moves to this file. A write happens under the
        binding's own lock, after the same reading again, so two openers of
        two files with one id cannot both bind; atomic and owner-only, as
        the head is. Raises OSError when the binding cannot be read
        (`read_binding`) or the ring cannot be written."""
        resolved = Path(store_file).resolve()
        settled = self._bound(self.read_binding(), resolved, holds_store)
        if settled is not None:
            return settled
        self.ensure_dir()
        with flock_excl(self.binding_path()):
            previous = self.read_binding()
            settled = self._bound(previous, resolved, holds_store)
            if settled is not None:
                return settled
            self._write_binding(resolved)
        return StoreBinding(previous, False, True)

    def bound_elsewhere(
        self, store_file: Path, *, holds_store: Callable[[Path], bool]
    ) -> Path | None:
        """The store file this ring is bound to when that is another file
        than ``store_file`` and ``holds_store`` says it still holds the
        store (`bind_store`'s ``elsewhere``), else None. Reads only, and
        writes no binding: what a reader's open asks before it signs with a
        key that matches (`Store.open`). Raises OSError as `read_binding`."""
        settled = self._bound(
            self.read_binding(), Path(store_file).resolve(), holds_store
        )
        return settled.previous if settled is not None and settled.elsewhere else None

    def rebind_store(self, store_file: Path) -> Path | None:
        """Bind this ring to ``store_file`` (resolved) whatever it is bound
        to now, and return the file it was bound to before (None when it
        was bound to none). One caller, on the record: a restore, which has
        just made the ring's keys, head and anchor the restored file's
        (`backup.restore_bundle`). Under the binding's lock; raises OSError
        when the ring cannot be written."""
        resolved = Path(store_file).resolve()
        self.ensure_dir()
        with flock_excl(self.binding_path()):
            try:
                previous = self.read_binding()
            except OSError:
                previous = None
            if previous != resolved:
                self._write_binding(resolved)
        return previous

    def _write_binding(self, resolved: Path) -> None:
        payload = json.dumps({"path": str(resolved)}).encode("utf-8")
        atomic_write_bytes(self.binding_path(), payload, mode_before_rename=0o600)


class LogRow(NamedTuple):
    seq: int
    ts: str
    session: str | None
    kind: str
    payload: str
    prev_mac: str
    mac: str


def _row(raw: sqlite3.Row | tuple[Any, ...]) -> LogRow:
    return LogRow(
        int(raw[0]),
        str(raw[1]),
        None if raw[2] is None else str(raw[2]),
        str(raw[3]),
        str(raw[4]),
        str(raw[5]),
        str(raw[6]),
    )


_SELECT = "SELECT seq, ts, session, kind, payload, prev_mac, mac FROM log"


def stood_in(value: Any) -> str:
    """`str` of a log column. One that is not UTF-8 has a stand-in for what is
    none, and a NUL after it, which no signed field and no JSON text holds, so
    it can be looked through and is never taken for what was signed."""
    if isinstance(value, bytes):
        return value.decode("utf-8", "replace") + "\0"
    return str(value)


#: Text as `read_snapshot` reads it.
_any_text = functools.partial(str, encoding="utf-8", errors="surrogateescape")


@contextlib.contextmanager
def read_snapshot(conn: sqlite3.Connection) -> Iterator[None]:
    """One read transaction around the block, so every read in it sees
    the same store however many rows the daemon appends meanwhile; rolled
    back, since nothing in it writes. Inside a caller's transaction the
    caller's snapshot serves. Text that is not UTF-8, which only an editor
    of the file writes, reads with a stand-in for each byte that is none:
    the row it is in then fails its MAC and is reported, where the default
    is to raise at that row and end the read of every row after it."""
    if conn.in_transaction:
        yield
        return
    strict = conn.text_factory
    conn.text_factory = _any_text
    try:
        conn.execute("BEGIN")
        try:
            yield
        finally:
            conn.execute("ROLLBACK")
    finally:
        conn.text_factory = strict


def last_row(conn: sqlite3.Connection) -> LogRow | None:
    raw = conn.execute(f"{_SELECT} ORDER BY seq DESC LIMIT 1").fetchone()
    return None if raw is None else _row(raw)


def iter_rows(conn: sqlite3.Connection, since_seq: int = 0) -> Iterator[LogRow]:
    for raw in conn.execute(f"{_SELECT} WHERE seq > ? ORDER BY seq", (int(since_seq),)):
        yield _row(raw)


def append_row(
    conn: sqlite3.Connection,
    *,
    key: bytes,
    kind: str,
    payload: Mapping[str, Any],
    session: str | None = None,
    ts: str | None = None,
) -> LogRow:
    """Append one row inside the caller's transaction. The caller holds
    the write lock (``BEGIN IMMEDIATE``), which is what makes the seq and
    the prev_mac read here the ones the row is chained to. No more of the last
    row is read, so damage to it is `log verify`'s to report and stops no write."""
    previous = conn.execute(
        "SELECT seq, mac FROM log ORDER BY seq DESC LIMIT 1"
    ).fetchone()
    seq = 1 if previous is None else int(previous[0]) + 1
    if previous is None:
        prev_mac = GENESIS_MAC
    else:  # A BLOB is chained to by its `str`, as `last_row` reads it.
        blob = type(previous[1]) is bytes
        prev_mac = str(previous[1]) if blob else stood_in(previous[1])
    stamp = ts or _utcnow_iso()
    text = canonical_payload(payload)
    mac = compute_mac(
        key,
        seq=seq,
        ts=stamp,
        session=session,
        kind=kind,
        payload=text,
        prev_mac=prev_mac,
    )
    conn.execute(
        "INSERT INTO log(seq, ts, session, kind, payload, prev_mac, mac) "
        "VALUES (?, ?, ?, ?, ?, ?, ?)",
        (seq, stamp, session, kind, text, prev_mac, mac),
    )
    return LogRow(seq, stamp, session, kind, text, prev_mac, mac)


@dataclass
class ChainReport:
    """What verifying the chain found. ``status`` is ``tampered`` when a
    row fails its MAC, the chain breaks, a seq is skipped, the final
    segment's key is not the store's, a segment whose key is absent
    follows one whose key is held (``foreign_segment``), the origin
    anchor no longer matches the log (``origin_mismatch``), or the head
    names a row the log no longer holds; ``unverifiable`` when a leading
    segment's key is absent, there is no head, or the anchor's row carries
    its MAC and the key that signed it is not held; ``ok`` otherwise. ``origin`` is the anchor
    check (`OriginCheck.to_dict`); an absent anchor changes no status."""

    rows: int
    segments: list[dict[str, Any]] = field(default_factory=list)
    problems: list[dict[str, Any]] = field(default_factory=list)
    head: dict[str, Any] = field(default_factory=dict)
    origin: dict[str, Any] = field(default_factory=lambda: {"status": ORIGIN_ABSENT})
    status: str = "ok"
    erased: int = 0
    emptied: int = 0

    def to_dict(self) -> dict[str, Any]:
        """The report as JSON. ``erased``, how many rows stand by an
        ``erased`` row rather than by their own MAC, is there only when
        there are any, and so is ``emptied``, for an ``emptied`` row."""
        return {
            "status": self.status,
            "rows": self.rows,
            **({"erased": self.erased} if self.erased else {}),
            **({"emptied": self.emptied} if self.emptied else {}),
            "segments": list(self.segments),
            "problems": list(self.problems),
            "head": dict(self.head),
            "origin": dict(self.origin),
        }


def _rekey_fingerprints(row: LogRow) -> tuple[str, str] | None:
    try:
        payload = json.loads(row.payload)
        old = payload["old_fingerprint"]
        new = payload["new_fingerprint"]
    except _NOT_ONE:
        return None
    if not isinstance(old, str) or not isinstance(new, str):
        return None
    return old, new


def row_verifies(key: bytes, row: LogRow) -> bool:
    """Does ``row``'s MAC verify under ``key``?"""
    expected = compute_mac(
        key,
        seq=row.seq,
        ts=row.ts,
        session=row.session,
        kind=row.kind,
        payload=row.payload,
        prev_mac=row.prev_mac,
    )
    return same_mac(expected, row.mac)


class Erasure(NamedTuple):
    """What an ``erased`` row says of one row it names: the MAC the row
    keeps and the SHA-256 of the payload that stands there now. ``by`` is
    the kind of the row that says it, ``emptied`` for a put it emptied."""

    mac: str
    payload_sha256: str
    by: str = ERASED


def payload_sha256(payload: str) -> str:
    """The SHA-256 of a payload's text, as an ``erased`` row names it."""
    return hashlib.sha256(payload.encode("utf-8", errors="surrogatepass")).hexdigest()


@dataclass
class Erasures:
    """What a log's ``erased`` and ``emptied`` rows say (`erasures_from`):
    the rows they name one by one, by seq, and for each kind the blocks of
    emptied rows whose digest held, each its first and its last seq."""

    rows: dict[int, Erasure] = field(default_factory=dict)
    blocks: dict[str, list[tuple[int, int]]] = field(default_factory=dict)

    def replaced_by(self, row: LogRow) -> str | None:
        """The kind of the row that ``row`` stands by, None for its own MAC."""
        named = self.rows.get(row.seq)
        if named is not None:
            return named.by
        blocks = self.blocks.get(row.kind)
        if blocks:
            at = bisect.bisect_right(blocks, (row.seq, MAX_SEQ)) - 1
            if at >= 0 and row.seq <= blocks[at][1]:
                return EMPTIED
        return None


def block_rows(
    conn: sqlite3.Connection, first: int, last: int, kinds: Sequence[str]
) -> list[LogRow]:
    """The rows of `kinds` from the seq `first` to `last`, in seq order. The
    ``+`` keeps SQLite on the seqs: by kind it would read all of each."""
    marks = ", ".join("?" for _ in kinds)
    return [
        _row(raw)
        for raw in conn.execute(
            f"{_SELECT} WHERE seq BETWEEN ? AND ? AND +kind IN ({marks}) ORDER BY seq",
            (first, last, *kinds),
        )
    ]


def block_sha256(rows: Iterable[LogRow]) -> str:
    """The SHA-256 an ``emptied`` row keeps of a block: of the JSON list of
    each row's seq, stamp, session, kind and MAC, which is all that is left
    of a row but the MAC before it, and that one the chain links."""
    left = [[row.seq, row.ts, row.session, row.kind, row.mac] for row in rows]
    return payload_sha256(json.dumps(left, separators=(",", ":"), ensure_ascii=False))


def erasures_from(
    conn: sqlite3.Connection, key_of: Callable[[LogRow], bytes | None]
) -> Erasures:
    """What the log's ``erased`` and ``emptied`` rows say of others.
    ``key_of`` gives the key of the segment a row sits in, None when this
    machine holds none: a row that does not verify under a held key says
    nothing, and neither does an entry of another shape, one naming a row
    that does not come before it, or a block whose digest is not that of
    the rows there. A row named twice (two memories forgotten one after the
    other, both named in it) is held to the later one."""
    found = Erasures()
    blocks: dict[str, list[tuple[int, int]]] = {}
    for row in replaced_rows(conn):
        key = key_of(row)
        if key is None or not row_verifies(key, row):
            continue
        for entry in _listed(row.payload, "rows" if row.kind == ERASED else "repeats"):
            if row.kind == EMPTIED and isinstance(entry, list):
                entry = [*entry, _ERASED_SHA256]
            if not isinstance(entry, list) or len(entry) != 3:
                continue
            seq, mac, digest = entry
            if type(seq) is not int or not 0 < seq < row.seq:
                continue
            if isinstance(mac, str) and isinstance(digest, str):
                found.rows[seq] = Erasure(mac, digest, row.kind)
        if row.kind == ERASED:
            continue
        kinds = [k for k in _listed(row.payload, "kinds") if isinstance(k, str)]
        for entry in _listed(row.payload, "blocks"):
            if not isinstance(entry, list) or len(entry) != 3:
                continue
            first, last, digest = entry
            if type(first) is not int or type(last) is not int:
                continue
            if not 0 < first <= last < row.seq or not isinstance(digest, str):
                continue
            held = block_rows(conn, first, last, kinds)
            if not same_mac(block_sha256(held), digest):
                continue
            for emptied in held:
                found.rows.pop(emptied.seq, None)
            for kind in kinds:
                blocks.setdefault(kind, []).append((first, last))
    for kind, spans in blocks.items():
        joined = found.blocks[kind] = []
        for first, last in sorted(spans):
            if joined and first <= joined[-1][1]:
                joined[-1] = (joined[-1][0], max(last, joined[-1][1]))
            else:
                joined.append((first, last))
    return found


def _listed(payload: str, name: str) -> list[Any]:
    """The list a payload holds under ``name``, empty for any other payload."""
    try:
        value = json.loads(payload)[name]
    except (ValueError, KeyError, TypeError, RecursionError):
        return []
    return value if isinstance(value, list) else []


def replaced_rows(conn: sqlite3.Connection) -> Iterator[LogRow]:
    """The log's ``erased`` and ``emptied`` rows in seq order."""
    for raw in conn.execute(
        f"{_SELECT} WHERE kind IN (?, ?) AND seq > 0 ORDER BY seq", (ERASED, EMPTIED)
    ):
        yield _row(raw)


#: `payload_sha256` of `ERASED_PAYLOAD`, which every emptied row holds.
_ERASED_SHA256 = payload_sha256(ERASED_PAYLOAD)


def erased_rows(conn: sqlite3.Connection) -> Iterator[LogRow]:
    """The log's ``erased`` rows in seq order, through the kind index."""
    for raw in conn.execute(
        f"{_SELECT} WHERE kind = ? AND seq > 0 ORDER BY seq", (ERASED,)
    ):
        yield _row(raw)


def _forgets(conn: sqlite3.Connection, sql: str, *params: str) -> list[Any]:
    """The ``forgets`` rows `sql` asks for; none in a store an earlier
    build made and no owner's open has added the table to."""
    try:
        return conn.execute(sql, params).fetchall()
    except sqlite3.OperationalError as exc:
        if "no such table" not in str(exc):
            raise
        return []


def forgotten_ids(conn: sqlite3.Connection) -> set[str]:
    """Every id an ``erased`` row names as forgotten, and every id another
    of the owner's devices forgot (the ``forgets`` table). Read without
    checking the rows: it only keeps an import from bringing a record
    back, and a forged row could do no more than keep one out."""
    told = {str(row[0]) for row in _forgets(conn, "SELECT memory_id FROM forgets")}
    return told | erased_ids(conn)


def erased_ids(conn: sqlite3.Connection) -> frozenset[str]:
    """The ids of `forgotten_ids` that this store's ``erased`` rows name."""
    return frozenset(i for _, ids in forgotten_by_row(conn) for i in ids)


def forgotten_by_row(conn: sqlite3.Connection) -> Iterator[tuple[str, frozenset[str]]]:
    """Each ``erased`` row's stamp with the ids it is the first to name, so
    an id counts once, on the day it was forgotten. A row whose payload is
    not what a forget writes names none."""
    seen: set[str] = set()
    for row in erased_rows(conn):
        try:
            ids = json.loads(row.payload)["ids"]
        except (ValueError, KeyError, TypeError, RecursionError):
            continue
        if not isinstance(ids, list):
            continue
        fresh = frozenset(i for i in ids if isinstance(i, str)) - seen
        seen |= fresh
        yield row.ts, fresh


def is_forgotten(conn: sqlite3.Connection, record_id: str) -> bool:
    """Is ``record_id`` one of `forgotten_ids`? Asked for one id, by every
    write of a record the store does not hold."""
    return forgotten_at(conn, record_id) is not None


def forgotten_at(conn: sqlite3.Connection, record_id: str) -> str | None:
    """When ``record_id`` was forgotten, as its row is stamped, or None when
    it was not. SQLite looks it up in ``forgets``, then through the
    ``erased`` rows for the id as a whole JSON string, which among what such
    a row holds only its ``ids`` can be."""
    told = _told(conn, record_id)
    if told:
        return str(told[0][0])
    row = conn.execute(
        "SELECT ts FROM log WHERE kind = ? AND seq > 0 AND instr(payload, ?) > 0 "
        "ORDER BY seq LIMIT 1",
        (ERASED, json.dumps(record_id)),
    ).fetchone()
    return None if row is None else str(row[0])


def _told(conn: sqlite3.Connection, record_id: str) -> list[Any]:
    return _forgets(conn, "SELECT at FROM forgets WHERE memory_id = ?", record_id)


def is_told_forgotten(conn: sqlite3.Connection, record_id: str) -> bool:
    """Whether another of the owner's devices forgot ``record_id``."""
    return bool(_told(conn, record_id))


def is_erased(payload: str) -> bool:
    """Is ``payload`` what an erased row holds in place of its own? Such
    a row is read as no mutation, no event and no version of a record."""
    return payload == ERASED_PAYLOAD


def row_stands(key: bytes, row: LogRow, erasures: Erasures) -> bool:
    """Is ``row`` as the store left it: its MAC verifies under ``key``, or
    an ``erased`` or ``emptied`` row names it and it carries the MAC and the
    payload named there (the module docstring, "Erased rows")? A row that is
    named is held to that alone, so one whose old payload was put back does
    not stand."""
    named = erasures.rows.get(row.seq)
    if named is not None:
        return same_mac(named.mac, row.mac) and same_mac(
            named.payload_sha256, payload_sha256(row.payload)
        )
    if erasures.replaced_by(row) is not None:
        return is_erased(row.payload)
    return row_verifies(key, row)


def same_mac(a: str, b: str) -> bool:
    """Do two MAC texts match, in constant time? Compared as UTF-8 bytes:
    `hmac.compare_digest` raises TypeError on a str that is not ASCII, and
    a MAC column, a record's pointer or a head checkpoint holds whatever
    an editor wrote into it, which must read as a mismatch, not end the
    open, the read, `log verify`, the export or the anchor check in a
    traceback. The package's one MAC comparison: `audit_export`, `anchor`,
    `backup`, `history` and `store_provenance` all call this one."""
    return hmac.compare_digest(
        a.encode("utf-8", errors="surrogatepass"),
        b.encode("utf-8", errors="surrogatepass"),
    )


@dataclass(frozen=True)
class OriginCheck:
    """What checking the origin anchor against the log found: ``status``
    is one of ``ok``, ``absent``, ``mismatch`` or ``unverifiable`` (the
    ``ORIGIN_*`` names), ``seq`` the anchor's seq when there is one, and
    ``reason`` why a mismatch is one: ``missing`` (no row at that seq),
    ``mac`` (the row carries another MAC) or ``signature`` (the key the
    anchor names, or on an anchor that names none any key the ring holds,
    is held and does not verify the row). ``signer`` is the fingerprint of
    the held key that verified the row when the anchor holds; it is not
    part of a report."""

    status: str
    seq: int | None = None
    reason: str | None = None
    signer: str | None = field(default=None, compare=False)

    @property
    def holds(self) -> bool:
        return self.status == ORIGIN_OK

    @property
    def broken(self) -> bool:
        return self.status == ORIGIN_MISMATCHED

    def to_dict(self) -> dict[str, Any]:
        """``{"status", "seq"?, "reason"?}``, in the style of a report's
        head: ``seq`` only when there is an anchor, ``reason`` only on a
        mismatch."""
        out: dict[str, Any] = {"status": self.status}
        if self.seq is not None:
            out["seq"] = self.seq
        if self.reason is not None:
            out["reason"] = self.reason
        return out

    def problem(self) -> dict[str, Any]:
        """The ``origin_mismatch`` problem a report carries for a broken
        anchor (`broken`)."""
        return {
            "seq": self.seq,
            "kind": ORIGIN_KIND,
            "problem": ORIGIN_MISMATCH,
            "reason": self.reason,
        }


def _ring_keys(keyring: KeyRing, current_key: bytes | None) -> Iterator[bytes]:
    """The keys an anchored row is tried against, lazily: the caller's own
    key first, so a store under one key spends one HMAC and reads no key
    file, then every key the ring holds."""
    if current_key is not None:
        yield current_key
    for key in keyring.held_keys():
        if key != current_key:
            yield key


def _check_origin(
    origin: HistoryOrigin | None,
    row: LogRow | None,
    keys: Callable[[], Iterable[bytes]],
) -> OriginCheck:
    """Check ``origin`` against ``row``, the log's row at its seq (None
    when there is none): the row must be there, carry the anchor's MAC,
    and verify under one of ``keys``. The first two need no key, so a
    ring that holds none still sees a row deleted or replaced; it only
    cannot say whether the row is still the one its key signed.

    A row with the anchor's MAC that no held key verifies is one of two
    things. Either it was rewritten under its own MAC (an editor changed
    a field and kept the ``mac`` column, so the copied-store rule would
    pass this machine's history off as a copy's), or the key that signed
    it is gone (the user lost the key file; an editor of the store file
    cannot remove it). The anchor's ``key_fingerprint`` tells them apart:
    when that key is among ``keys`` it is the rewrite, ``mismatch``; when
    it is not, no key here can say, ``unverifiable``, and putting the key
    back answers it. An anchor that names no key (written before anchors
    named one) cannot tell, and reads as the rewrite, as it did then,
    until the owner's opener names its key (`KeyRing.name_origin_key`)."""
    if origin is None:
        return OriginCheck(ORIGIN_ABSENT)
    if row is None:
        return OriginCheck(ORIGIN_MISMATCHED, origin.seq, "missing")
    if not same_mac(row.mac, origin.mac):
        return OriginCheck(ORIGIN_MISMATCHED, origin.seq, "mac")
    tried = False
    signer_held = False
    for key in keys():
        tried = True
        if row_verifies(key, row):
            return OriginCheck(ORIGIN_OK, origin.seq, signer=fingerprint(key))
        if fingerprint(key) == origin.key_fingerprint:
            signer_held = True
    if not tried:
        return OriginCheck(ORIGIN_UNVERIFIABLE, origin.seq)
    if origin.key_fingerprint is None or signer_held:
        return OriginCheck(ORIGIN_MISMATCHED, origin.seq, "signature")
    return OriginCheck(ORIGIN_UNVERIFIABLE, origin.seq)


def check_origin(
    conn: sqlite3.Connection,
    *,
    keyring: KeyRing,
    current_key: bytes | None = None,
) -> OriginCheck:
    """Check the ring's origin anchor against the log on ``conn``: one
    file read, one lookup by primary key and, for a store whose anchored
    row its current key signed, one HMAC. ``current_key``, the key the
    caller already holds, is tried first without reading its file
    again."""
    origin = keyring.read_origin()
    row: LogRow | None = None
    if origin is not None:
        raw = conn.execute(f"{_SELECT} WHERE seq = ?", (origin.seq,)).fetchone()
        row = None if raw is None else _row(raw)
    return _check_origin(origin, row, lambda: _ring_keys(keyring, current_key))


@dataclass(frozen=True)
class Segment:
    """One run of the chain under one key: from ``first_row`` (the log's
    first row, or a ``rekey`` row) to the row before the next ``rekey``.

    ``key_fingerprint`` is the key the log names for it, or, for a leading
    segment whose named key is not held, the held key its first row's MAC
    verifies under. ``key`` is that key when this machine holds it and
    None otherwise. ``foreign`` marks a segment whose key is not held and
    that comes after a segment whose key is: rows appended without the
    key to history this machine signed (the module docstring). Under an
    origin anchor that holds, it marks instead a segment whose key is not
    held and that does not end before the anchor's seq."""

    first_seq: int
    key_fingerprint: str
    key: bytes | None = field(default=None, repr=False, compare=False)
    foreign: bool = False
    first_row: LogRow | None = field(default=None, repr=False, compare=False)

    @property
    def held(self) -> bool:
        return self.key is not None


def _leading_key(
    keyring: KeyRing,
    named: str,
    first_row: LogRow,
    current_key: bytes | None,
) -> tuple[str, bytes | None]:
    """The leading segment's fingerprint and key. Its own key never signed
    its name (the first ``rekey`` row's ``old_fingerprint``, or the
    store's meta when no ``rekey`` row exists), so when the named key is
    not held the first row is tried against every key the ring holds: a
    writer without the key who renames this machine's own history must
    not turn it into the copied-store case, whose rows keep their labels.
    A key that verifies the first row is the key that signed it. A first
    row rewritten as well verifies under none, and the rename stands (the
    module docstring), unless the origin anchor says where this machine's
    history begins (`check_origin`)."""
    if current_key is not None and fingerprint(current_key) == named:
        return named, current_key
    key = keyring.key_named_by_log(named) if named else None
    if key is not None:
        return named, key
    candidates = keyring.held_keys()
    if current_key is not None and current_key not in candidates:
        candidates.insert(0, current_key)
    for candidate in candidates:
        if row_verifies(candidate, first_row):
            return fingerprint(candidate), candidate
    return named, None


def _anchored(segments: list[Segment], origin_seq: int) -> list[Segment]:
    """The segments under an origin anchor that holds: a segment whose key
    is not held is foreign unless it ends before ``origin_seq`` (the next
    segment starts at or before it), whatever came before it. A segment
    that ends before the anchor is history this store had before this
    machine first signed it: a copied store's, leading. A held segment is
    never foreign."""
    out: list[Segment] = []
    for position, segment in enumerate(segments):
        following = segments[position + 1] if position + 1 < len(segments) else None
        ends_before = following is not None and following.first_seq <= origin_seq
        foreign = not segment.held and not ends_before
        out.append(
            segment
            if segment.foreign == foreign
            else dataclasses.replace(segment, foreign=foreign)
        )
    return out


def _segments_from(
    first_row: LogRow | None,
    rekey_rows: Iterable[LogRow],
    *,
    keyring: KeyRing,
    current_fingerprint: str,
    current_key: bytes | None,
    origin_seq: int | None = None,
) -> list[Segment]:
    """The segment map from the log's first row and its ``rekey`` rows in
    seq order: the one definition `verify_chain` and the store's reads
    share. A ``rekey`` row whose payload names no fingerprints opens a
    segment under the empty name, which no key holds. ``origin_seq`` is
    the seq of an origin anchor that holds (`check_origin`); with it,
    which segments are foreign is read off the anchor (`_anchored`), and
    without it off the order of held and unheld segments."""
    if first_row is None:
        return []
    starts: list[tuple[LogRow, str]] = []
    leading_name = current_fingerprint
    for position, row in enumerate(rekey_rows):
        names = _rekey_fingerprints(row)
        if position == 0 and names is not None:
            leading_name = names[0]
        starts.append((row, "" if names is None else names[1]))
    segments: list[Segment] = []
    held_seen = False
    if not starts or starts[0][0].seq != first_row.seq:
        name, key = _leading_key(keyring, leading_name, first_row, current_key)
        segments.append(Segment(first_row.seq, name, key, False, first_row))
        held_seen = key is not None
    keys: dict[str, bytes | None] = {}
    if current_key is not None:
        keys[fingerprint(current_key)] = current_key
    for row, name in starts:
        if name not in keys:
            keys[name] = keyring.key_named_by_log(name) if name else None
        key = keys[name]
        segments.append(Segment(row.seq, name, key, key is None and held_seen, row))
        held_seen = held_seen or key is not None
    if origin_seq is not None:
        return _anchored(segments, origin_seq)
    return segments


class ChainTrust(NamedTuple):
    """The chain's segments and the origin anchor check they were read
    under (`chain_trust`)."""

    segments: list[Segment]
    origin: OriginCheck


def chain_trust(
    conn: sqlite3.Connection,
    *,
    keyring: KeyRing,
    current_fingerprint: str,
    current_key: bytes | None = None,
) -> ChainTrust:
    """The chain's segments, in seq order, each with the key that verifies
    it when this machine holds one and whether it is foreign, and the
    check of the origin anchor that decided which are. Reads the ``rekey``
    rows through the ``log_by_kind`` index, and the first row and the
    anchored row by primary key, so it costs a few rows and one HMAC for
    the anchor, never a scan of the log. ``current_fingerprint`` names the
    leading segment when the log has no ``rekey`` row (the store's meta);
    ``current_key``, the key the caller already holds, is used without
    reading its file again.

    Only the rows from seq 1 on are read, the rows `verify_chain` walks
    (`iter_rows`). No store writes a row below seq 1 (`append_row`), so
    one there is an editor's, and a map read from it would let that
    editor open the log with a segment of its own: ending it with a
    ``rekey`` row that names this machine's key puts it before an anchor
    at seq 1, where it would read as a copied store's history."""
    origin = check_origin(conn, keyring=keyring, current_key=current_key)
    first = conn.execute(f"{_SELECT} WHERE seq > 0 ORDER BY seq LIMIT 1").fetchone()
    rekeys = [
        _row(raw)
        for raw in conn.execute(
            f"{_SELECT} WHERE kind = ? AND seq > 0 ORDER BY seq", (REKEY,)
        )
    ]
    segments = _segments_from(
        None if first is None else _row(first),
        rekeys,
        keyring=keyring,
        current_fingerprint=current_fingerprint,
        current_key=current_key,
        origin_seq=origin.seq if origin.holds else None,
    )
    return ChainTrust(segments, origin)


def chain_segments(
    conn: sqlite3.Connection,
    *,
    keyring: KeyRing,
    current_fingerprint: str,
    current_key: bytes | None = None,
) -> list[Segment]:
    """The segments of `chain_trust`, without the anchor check they were
    read under."""
    return chain_trust(
        conn,
        keyring=keyring,
        current_fingerprint=current_fingerprint,
        current_key=current_key,
    ).segments


def last_rekey_name(conn: sqlite3.Connection) -> str | None:
    """The fingerprint the log's last ``rekey`` row names as the new key
    (the empty string when its payload names none), or None when the log
    has no ``rekey`` row. One indexed lookup, over the rows `chain_trust`
    reads (seq 1 on)."""
    raw = conn.execute(
        f"{_SELECT} WHERE kind = ? AND seq > 0 ORDER BY seq DESC LIMIT 1", (REKEY,)
    ).fetchone()
    if raw is None:
        return None
    names = _rekey_fingerprints(_row(raw))
    return "" if names is None else names[1]


class RowCheck:
    """Whether each row stands (`row_stands`), under the key of the segment
    it sits in, by one map of the segments (`chain_trust`) for every check
    of the log: `log verify`, `log export` and `memory history` never give
    one row two verdicts. Reads the ``rekey`` and ``erased`` rows only, so
    it is made and used inside one read snapshot."""

    def __init__(
        self,
        conn: sqlite3.Connection,
        *,
        keyring: KeyRing,
        current_fingerprint: str,
    ) -> None:
        trust = chain_trust(
            conn, keyring=keyring, current_fingerprint=current_fingerprint
        )
        self.origin: OriginCheck = trust.origin
        self.segments: list[Segment] = trust.segments
        self._first_seqs = [s.first_seq for s in trust.segments]
        self.erasures = erasures_from(conn, lambda row: self.key(row.seq))

    def segment(self, seq: int) -> Segment | None:
        """The segment the row at ``seq`` sits in."""
        index = bisect.bisect_right(self._first_seqs, seq) - 1
        return None if index < 0 else self.segments[index]

    def key(self, seq: int) -> bytes | None:
        segment = self.segment(seq)
        return None if segment is None else segment.key

    def stands(self, row: LogRow) -> bool | None:
        """None when the key of its segment is not held here."""
        key = self.key(row.seq)
        return None if key is None else row_stands(key, row, self.erasures)


class ChainWalk:
    """The chain check, fed the log's rows one at a time in seq order
    (`take`), so no caller holds the log in memory. Made and finished
    inside one read snapshot of ``conn`` (`read_snapshot`), whose rows it
    is fed; ``head`` is the head checkpoint as read before that snapshot.

    The head is a file beside the key, which a writer moves after its
    commit, so its order matters. Read before the snapshot, it names a row
    the snapshot holds, unless that row was taken out: a row committed
    since is only newer than it. Read after, it can name a row committed
    since the snapshot, which would read as a deleted tail. So a head past
    the snapshot's rows counts only when it was read before."""

    def __init__(
        self,
        conn: sqlite3.Connection,
        *,
        keyring: KeyRing,
        current_fingerprint: str,
        head: Head | None,
    ) -> None:
        self._conn = conn
        self._keyring = keyring
        self._current = current_fingerprint
        self._head = head
        self.report = ChainReport(rows=0)
        check = RowCheck(conn, keyring=keyring, current_fingerprint=current_fingerprint)
        self._origin = check.origin
        self.report.origin = check.origin.to_dict()
        if check.origin.broken:
            self.report.problems.append(check.origin.problem())
        self._starts = {s.first_seq: s for s in check.segments}
        self._erasures = check.erasures
        self._segment: dict[str, Any] | None = None
        self._key: bytes | None = None
        self._expected_seq = 1
        self._previous: LogRow | None = None
        self._foreign: list[dict[str, Any]] = []

    def _problem(self, row: LogRow, name: str, **detail: Any) -> None:
        self.report.problems.append(
            {"seq": row.seq, "kind": row.kind, "problem": name, **detail}
        )

    def _open_segment(self, row: LogRow, named: Segment) -> dict[str, Any]:
        self._key = named.key
        segment = {
            "first_seq": row.seq,
            "last_seq": row.seq,
            "key_fingerprint": named.key_fingerprint,
            "status": "ok" if named.held else "unverifiable",
            "rows": 0,
        }
        self.report.segments.append(segment)
        if named.foreign:
            self._foreign.append(segment)
        self._segment = segment
        return segment

    def take(self, row: LogRow) -> None:
        """The next row: contiguity, linkage, and the MAC under its
        segment's key."""
        self.report.rows += 1
        if row.kind == REKEY and _rekey_fingerprints(row) is None:
            # The chain continues under a key nothing names; every
            # following row is unverifiable until the next rekey.
            self._problem(row, "payload_invalid")
        segment = self._segment
        if row.seq in self._starts:
            segment = self._open_segment(row, self._starts[row.seq])
        assert segment is not None
        segment["last_seq"] = row.seq
        segment["rows"] += 1
        if row.seq != self._expected_seq:
            self._problem(row, "seq_gap", expected=self._expected_seq)
        self._expected_seq = row.seq + 1
        previous = self._previous
        if row.prev_mac != (GENESIS_MAC if previous is None else previous.mac):
            self._problem(row, "chain_break")
        if self._key is not None:
            if not row_stands(self._key, row, self._erasures):
                self._problem(row, "mac_mismatch")
                segment["status"] = "tampered"
            else:
                by = self._erasures.replaced_by(row)
                self.report.erased += by == ERASED
                self.report.emptied += by == EMPTIED
        self._previous = row

    def _head_status(self) -> dict[str, Any]:
        """The head checkpoint against the rows taken (the class docstring).
        One a writer moved meanwhile to a row the snapshot holds stands for
        the one read before it."""
        head, last = self._head, self._previous
        now = self._keyring.read_head()
        if now is not None and last is not None and now.seq <= last.seq:
            head = now
        if head is None:
            return {"status": "absent"}
        named: str | None = None
        if last is not None and 0 < head.seq <= last.seq:
            raw = self._conn.execute(
                "SELECT mac FROM log WHERE seq = ?", (head.seq,)
            ).fetchone()
            named = None if raw is None else str(raw[0])
        if last is None or head.seq > last.seq:
            status = "tail_deleted"
        elif named is None or not same_mac(head.mac, named):
            status = "mismatch"
        else:
            status = "ok" if head.seq == last.seq else "stale"
        return {"status": status, "seq": head.seq, "mac": head.mac}

    def finish(self) -> ChainReport:
        """The report, once every row was taken."""
        report, segment = self.report, self._segment
        for stray in self._foreign:
            report.problems.append(
                {
                    "seq": stray["first_seq"],
                    "kind": REKEY,
                    "problem": FOREIGN_SEGMENT,
                    "first_seq": stray["first_seq"],
                    "last_seq": stray["last_seq"],
                    "key_fingerprint": stray["key_fingerprint"],
                }
            )
        if segment is not None and segment["key_fingerprint"] != self._current:
            report.problems.append(
                {
                    "seq": segment["last_seq"],
                    "kind": REKEY,
                    "problem": "final_key_mismatch",
                    "expected": self._current,
                    "found": segment["key_fingerprint"],
                }
            )
        report.head = self._head_status()
        if any(p["problem"] in TAMPER_PROBLEMS for p in report.problems) or report.head[
            "status"
        ] in {"tail_deleted", "mismatch"}:
            report.status = "tampered"
        elif (
            report.head["status"] == "absent"
            or self._origin.status == ORIGIN_UNVERIFIABLE
            or any(s["status"] == "unverifiable" for s in report.segments)
        ):
            report.status = "unverifiable"
        else:
            report.status = "ok"
        return report


def verify_chain(
    conn: sqlite3.Connection, *, keyring: KeyRing, current_fingerprint: str
) -> ChainReport:
    """Walk every row in seq order, checking contiguity, linkage and the
    MAC under the segment's key; then the head against the last row
    (`ChainWalk`). A segment is verified under the key `chain_segments`
    gives it, so the audit and the store's reads agree on which rows a key
    covers, and a foreign segment is reported as ``foreign_segment`` with
    its range. The origin anchor is checked first, as `chain_trust` checks
    it; a broken one is ``origin_mismatch``, and the foreign segments are
    then the ones that follow a held segment, the rule without an anchor.
    So are they under an anchor whose key is no longer held, which makes
    the report ``unverifiable`` and no worse on its own."""
    head = keyring.read_head()
    with read_snapshot(conn):
        walk = ChainWalk(
            conn, keyring=keyring, current_fingerprint=current_fingerprint, head=head
        )
        for row in iter_rows(conn):
            walk.take(row)
        return walk.finish()


# ---------------------------------------------------------------------------
# History replaced: `store_restored` and `history_accepted`
# ---------------------------------------------------------------------------


def history_replaced_kind(entry: Mapping[str, Any]) -> str:
    """The kind of a restore record entry (`backup.restore_record_path`):
    its own ``kind`` when that is one of `HISTORY_REPLACED`, else
    ``history_accepted`` for an entry marked ``accepted_history`` (as `log
    accept-history` writes it), else ``store_restored`` (a restore's entry
    from before entries named their kind)."""
    kind = entry.get("kind")
    if isinstance(kind, str) and kind in HISTORY_REPLACED:
        return kind
    if entry.get("accepted_history") is True:
        return HISTORY_ACCEPTED
    return STORE_RESTORED


def history_replaced_row(entry: Mapping[str, Any]) -> dict[str, Any] | None:
    """The log row a restore record entry names, as ``{seq}`` or ``{seq,
    mac}``: its ``row``, else its ``seq`` (as `log accept-history` writes
    it). None when it names none: the row was not appended (the store
    opened for reading only, or the run failed between the entry and the
    row), or the entry is from before entries named it."""
    row = entry.get("row")
    if isinstance(row, Mapping) and type(row.get("seq")) is int:
        mac = row.get("mac")
        return {"seq": row["seq"], **({"mac": mac} if isinstance(mac, str) else {})}
    seq = entry.get("seq")
    return {"seq": seq} if type(seq) is int else None


def append_history_replaced(
    store: Store, kind: str, entry: Mapping[str, Any]
) -> dict[str, Any] | None:
    """Append the control row of `kind` (one of `HISTORY_REPLACED`) to
    `store`'s log and return it as ``{seq, mac}``: the restore record's
    `entry` (less ``row``, which names this row) and this build's version,
    signed under the store's current key in a write transaction of its own
    (`Store._transaction`), so the head checkpoint moves to it as after
    any write. None, and nothing written, when the store opened for
    reading only (``PRAGMA query_only``: a store waiting on a schema step
    this build runs, or one whose versions keep this build to reading);
    such a store writes nothing until it is opened for writing, and the
    record keeps the entry with ``row`` null.

    The record beside the head says what replaced the history only on the
    host that ran it, and only while the keys directory keeps it; the row
    puts it on the log itself, so `log export` ships it as a ``control``
    row, `memory history` shows it in the history of every record older
    than it, and `log verify` lists it and checks its MAC as any row's. A
    store that cannot append (its key is not held) raises."""
    from . import __version__

    if kind not in HISTORY_REPLACED:
        raise ValueError(f"{kind!r} is not a kind that replaces a store's history")
    if store.conn.execute("PRAGMA query_only").fetchone()[0]:
        return None
    payload = {name: value for name, value in entry.items() if name != "row"}
    payload.update(kind=kind, engine_version=__version__)
    with store._transaction() as tx:
        row = store._append(tx, kind, payload, session=None)
    return {"seq": row.seq, "mac": row.mac}


__all__ = [
    "CAPTURE_CLOSE",
    "CAPTURE_KINDS",
    "CAPTURE_MEMBER",
    "CAPTURE_OPEN",
    "CAPTURE_RELATIONS",
    "CAPTURE_UNDO",
    "CONTROL_KINDS",
    "EMPTIED",
    "ERASED",
    "ERASED_PAYLOAD",
    "Erasure",
    "Erasures",
    "FOREIGN_SEGMENT",
    "GENESIS_MAC",
    "INDEX_REBUILT",
    "HISTORY_REPLACED",
    "HISTORY_ACCEPTED",
    "KEY_ADOPTED",
    "KEY_BYTES",
    "KEY_IMPORTED",
    "MAX_SEQ",
    "MIGRATE_V8",
    "ORIGIN_ABSENT",
    "ORIGIN_KIND",
    "ORIGIN_MISMATCH",
    "ORIGIN_MISMATCHED",
    "ORIGIN_OK",
    "ORIGIN_UNVERIFIABLE",
    "REKEY",
    "STORE_CREATED",
    "STORE_ID_PATTERN",
    "STORE_RESTORED",
    "TAMPER_PROBLEMS",
    "ChainReport",
    "ChainTrust",
    "ChainWalk",
    "Head",
    "HistoryOrigin",
    "KeyRing",
    "KeyUnreadableError",
    "LogRow",
    "OriginCheck",
    "RowCheck",
    "Segment",
    "StoreBinding",
    "append_history_replaced",
    "append_row",
    "block_rows",
    "block_sha256",
    "canonical_payload",
    "chain_segments",
    "chain_trust",
    "check_origin",
    "compute_mac",
    "default_keys_dir",
    "erased_rows",
    "erasures_from",
    "fingerprint",
    "forgotten_at",
    "forgotten_ids",
    "is_forgotten",
    "history_replaced_kind",
    "history_replaced_row",
    "is_cut_short",
    "erased_ids",
    "forgotten_by_row",
    "is_erased",
    "is_told_forgotten",
    "iter_rows",
    "last_rekey_name",
    "last_row",
    "parse_origin",
    "payload_sha256",
    "replaced_rows",
    "read_snapshot",
    "row_stands",
    "row_verifies",
    "same_mac",
    "stood_in",
    "verify_chain",
]
