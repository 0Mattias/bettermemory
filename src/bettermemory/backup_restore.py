"""The plan ``backup.restore_bundle`` reads before it changes anything.

Once the bundle verifies, ``restore_bundle`` reads what the restore would
change through ``_plan_restore``: the key actions, where the store is moved
aside, the head and origin anchor before and after, the binding and the
record's path. It sets the report's ``plan`` and returns a ``_RestorePlan``
that ``backup._apply_restore`` carries out. The order and why are in
``backup``'s module docstring. ``backup`` imports this only when a restore
runs, and it reads ``backup``'s names through the module when it runs, so
a patch on ``backup`` reaches it.

The plan is apart from ``backup`` so that splitting ``restore_bundle``
(ENG-97) keeps ``backup`` under the package's 2,000-line bound (ENG-96).
This module is not the ``<store_id>.backup_restore.json`` record a
restore writes (``backup.restore_record_path``).
"""

from __future__ import annotations

import contextlib
import os
import shlex
from collections.abc import Mapping
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from . import backup as _backup
from . import restore_lock
from .log import (
    Head,
    HistoryOrigin,
    KeyRing,
    KeyUnreadableError,
    fingerprint,
    is_cut_short,
    parse_origin,
)
from .time_utils import isoformat_utc


@dataclass(frozen=True)
class _RestorePlan:
    """What a restore changes, read before it changes anything."""

    store_id: str
    live: KeyRing
    bundle_ring: KeyRing
    head: Head
    actions: list[dict[str, Any]]
    aside: Path
    origin: HistoryOrigin | None
    bound: Path | None
    binding_after: str
    record: Path
    trusted_key: str | None
    #: Keys the user named (`backup_verify.given_keys`), never printed.
    given: Mapping[str, bytes] = field(default_factory=dict, repr=False)


def _displaced(bundle: Path, keys_root: Path, store_file: Path) -> Path | None:
    """The store file the key ring is bound to when that is another one than
    `store_file` and still holds the store the bundle is of (or cannot be
    read to tell), else None: the store a restore to `store_file` leaves
    open for reading only, since the ring's key, head and binding become the
    restored file's."""
    from .store_keys import _key_ring_elsewhere

    try:
        store_id = str(_backup.read_manifest(bundle)["store_id"])
    except _backup._ManifestProblem:
        return None
    return _key_ring_elsewhere(
        KeyRing(keys_root, store_id), store_file, store_id, warn=False
    )[0]


def _displaced_detail(displaced: Path, bundle: Path) -> str:
    """Why a restore beside a store still in use waits for its own word, and
    how to only look into a backup."""
    return (
        f"the store this bundle was made of is still in use at {displaced}. A "
        "restore here takes its keys, and that store then opens for reading only: "
        "every session that uses it stops saving. To move the store here all the "
        "same, close those sessions and run this again with --move-store. To look "
        f"into the backup and change nothing, copy {_backup.SNAPSHOT_NAME} out of "
        f"{bundle} into an empty directory and name that directory in "
        "BETTERMEMORY_DIR: such a copy opens for reading only"
    )


def _hold_displaced(displaced: Path, stack: contextlib.ExitStack) -> str | None:
    """Keep every opener off the store at `displaced` until `stack` ends, or
    say why that cannot be done now. A session that has it open goes on
    writing with the key it read, and moves the head checkpoint past the
    restored log, which then reads ``tampered``."""
    try:
        held = restore_lock.acquire(displaced)
    except OSError:
        # Not to be opened by this account, so no session of it has it open
        # (a volume that is away); the user has said that it moves.
        return None
    if held is None:
        return (
            f"a process is opening or reading the store at {displaced}; run the "
            "restore again when it has finished"
        )
    stack.callback(held.release, clear=held.previous is None)
    return restore_lock.probe(displaced)


def _unverified_detail(
    verification: Mapping[str, Any],
    bundle: Path,
    keys_root: Path,
    given: Mapping[str, bytes],
) -> str:
    """Why `backup restore` refuses a bundle that does not verify and, when
    what is missing is a key, which one and how to give it: `key import`
    files a key only for a store that is there, and on the machine a backup
    is brought to there is none yet."""
    said = (
        f"the bundle does not verify ({verification['status']}); run "
        f"`bettermemory backup verify {shlex.quote(str(bundle))}` for the report"
    )
    if verification["status"] == _backup.MISMATCHED:
        return said
    for problem in verification["problems"]:
        if problem["problem"] == _backup.NOT_CHECKED:
            return f"nothing changed: {problem['detail']}, then restore again"
    if given and not any(k["fingerprint"] in given for k in verification["keys"]):
        return f"{said}. No key in the file named with --key-file signed this bundle"
    give = (
        "run the restore again with `--key-file FILE`, a file `bettermemory key "
        "export` wrote or a copy of the store's .key file, kept apart from the "
        "bundle"
    )
    foreign = [
        str(p["fingerprint"])[:16]
        for p in verification["problems"]
        if p["problem"] == "foreign_segment"
    ]
    if foreign:
        # A keys directory put back from before a `key rotate` and a bundle
        # someone rekeyed look the same from here.
        return (
            f"{said}. {keys_root} holds an earlier key of this store, and the "
            f"bundle goes on under {', '.join(foreign)}, which only the bundle "
            "carries: either the keys directory is from before a `key rotate`, or "
            "someone without the store's key added to the bundle. If you have that "
            f"key, {give}. Without it no flag restores this bundle, since nothing "
            "here can tell the two apart"
        )
    if verification["manifest_mac"] == _backup.UNVERIFIABLE:
        signer = str(verification["log"]["key_fingerprint"])[:16]
        return (
            f"{said}. The key {signer} it is signed with is not in {keys_root}, so "
            f"nothing shows that this store's key holder made it: {give}"
        )
    return said


def _kept_out(live: KeyRing, actions: list[dict[str, Any]]) -> str | None:
    """Why a key this restore files cannot be, or None: another key is at a
    name it needs. Found here, before the store is moved: met after, it left
    a part-restored store that no run of the same restore could finish."""
    for action in actions:
        # A key made current is written over the one it retires, whose own
        # name is the one that must be free; a retired key goes to its own.
        current = action["action"] == "make_current"
        name = action["retires"] if current else action["fingerprint"]
        if name is None:
            continue
        path = live.retired_path(name)
        try:
            held = path.read_bytes()
        except FileNotFoundError:
            continue
        except OSError as exc:
            return f"the key file {path} cannot be read ({exc}); nothing changed"
        if fingerprint(held) != name and not is_cut_short(held):
            return (
                f"{path}, where the key {name[:16]} is to be kept, holds another "
                "key: move that file aside and run the restore again; nothing "
                "changed"
            )
    return None


def _plan_restore(
    verification: dict[str, Any],
    self_signed: bool,
    *,
    bundle: Path,
    given: Mapping[str, bytes],
    store_file: Path,
    keys_root: Path,
    moment: datetime,
    stamp: str,
    report: dict[str, Any],
) -> _RestorePlan | None:
    """Read what the restore would change and set the report's plan; returns the plan, or None with the refusal in the report."""
    trusted_key = (
        _backup._self_signed_fingerprint(verification) if self_signed else None
    )
    store_id = str(verification["store_id"])
    live = KeyRing(keys_root, store_id)
    bundle_ring = KeyRing(bundle, store_id)
    head = Head(
        seq=int(verification["head"]["seq"]),
        mac=str(verification["head"]["mac"]),
        ts=isoformat_utc(moment.astimezone(timezone.utc)),
    )
    needed = [str(k["fingerprint"]) for k in verification["keys"]]
    final = str(verification["log"]["key_fingerprint"])
    try:
        actions = _backup._key_actions(live, bundle_ring, needed, final, given)
    except KeyUnreadableError as exc:
        # Read as missing, the store's current key would be written over
        # by the bundle's. Refused before anything changes.
        report["detail"] = f"{exc}; make it readable and run the restore again"
        return None
    kept_out = _kept_out(live, actions)
    if kept_out is not None:
        report["detail"] = kept_out
        return None
    aside = _backup._aside_base(store_file, stamp)
    before = live.read_head()
    facts = _backup._store_facts(store_file)
    current_store_id = facts[0]
    origin = parse_origin(verification["origin"])
    origin_before = live.read_origin()
    try:
        bound = live.read_binding()
    except OSError:
        bound = None
    binding_before = _backup._path_str(bound)
    # A store file that is a symbolic link is itself what the restore renames,
    # and the restored store a file where the link was.
    linked = os.path.realpath(store_file) if store_file.is_symlink() else None
    binding_after = str(
        store_file.resolve()
        if linked is None
        else store_file.parent.resolve() / store_file.name
    )
    log_end = _backup._replaced_log_end(store_file, store_id, facts, bound)
    record = _backup.restore_record_path(keys_root, store_id)
    report["plan"] = {
        "current_store_id": current_store_id,
        "bundle_store_id": store_id,
        "move_aside": [
            {
                "from": str(_backup._sibling(store_file, s)),
                "to": str(_backup._sibling(aside, s)),
            }
            for s in _backup._SIBLING_SUFFIXES
            if _backup._sibling(store_file, s).exists()
        ],
        "keys": actions,
        "head": {
            "before": None
            if before is None
            else {"seq": before.seq, "mac": before.mac},
            "after": {"seq": head.seq, "mac": head.mac},
        },
        "log_end_before": log_end,
        "origin": {
            "before": _backup._origin_dict(origin_before),
            "after": _backup._origin_dict(origin),
        },
        "binding": {"before": binding_before, "after": binding_after},
        "linked_to": linked,
        "record": str(record),
        "trusted_bundle_key": trusted_key,
        "unfinished_restore": restore_lock.read_marker(store_file),
    }
    return _RestorePlan(
        store_id=store_id,
        live=live,
        bundle_ring=bundle_ring,
        head=head,
        actions=actions,
        aside=aside,
        origin=origin,
        bound=bound,
        binding_after=binding_after,
        record=record,
        trusted_key=trusted_key,
        given=given,
    )
