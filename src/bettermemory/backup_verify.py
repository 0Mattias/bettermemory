"""The checks ``backup.verify_bundle`` runs on a bundle, as named steps.

``verify_bundle`` reads the manifest, checks every file it lists
(``_check_bundle_files``), copies the snapshot into a scratch directory and
compares the manifest's claims with it (``_check_snapshot_claims``), files
the keys the snapshot's log names in a scratch key ring
(``_scratch_keys``), flags a foreign segment and reads the manifest's
signature (``_check_keys_and_signature``), then runs the store's own
``log_verify`` on the copy. Each step adds what it finds to the report's
``problems``. The verdicts are documented on ``verify_bundle``. ``backup``
imports these only when a bundle is verified, and they read ``backup``'s
names through the module when they run, so a patch on ``backup`` reaches
them.

These checks are apart from ``backup`` so that splitting
``verify_bundle`` (ENG-97) keeps ``backup`` under the package's
2,000-line bound (ENG-96).
"""

from __future__ import annotations

import contextlib
import errno
import os
import sqlite3
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import TYPE_CHECKING, Any

from . import backup as _backup
from .log import Head, KeyRing, fingerprint, same_mac
from .store_admission import StoreRefusedError

if TYPE_CHECKING:
    from .backup import SnapshotFacts

#: The errnos of a directory with no room left, or none left for this user.
_NO_ROOM = frozenset({errno.ENOSPC, getattr(errno, "EDQUOT", errno.ENOSPC)})


def _check_bundle_files(
    bundle: Path,
    manifest: dict[str, Any],
    report: dict[str, Any],
    problems: list[dict[str, Any]],
) -> bool:
    """Check every file the manifest lists against its size and hash, adding to ``report["files"]`` and ``problems``; returns whether the snapshot could not be read."""
    snapshot_unreadable = False
    for name, entry in sorted(manifest["files"].items()):
        path = bundle / name
        result: dict[str, Any] = {
            "name": name,
            "status": _backup.OK,
            "sha256": entry["sha256"],
            "size": entry["size"],
        }
        if not path.is_file():
            result["status"] = "missing"
            problems.append({"problem": "file_missing", "file": name})
        else:
            try:
                digest, size = _backup._file_digest(path)
            except OSError as exc:
                # A file this account cannot read (its mode, a lock, a
                # read error) proves nothing either way about what the
                # manifest says of it.
                result["status"] = "unreadable"
                problems.append(
                    {"problem": "file_unreadable", "file": name, "detail": str(exc)}
                )
                report["files"].append(result)
                snapshot_unreadable = (
                    snapshot_unreadable or name == _backup.SNAPSHOT_NAME
                )
                continue
            if size != entry["size"]:
                result["status"] = "size_mismatch"
                problems.append({"problem": "size_mismatch", "file": name})
            elif not same_mac(digest, str(entry["sha256"])):
                result["status"] = "sha256_mismatch"
                problems.append({"problem": "sha256_mismatch", "file": name})
        report["files"].append(result)
    return snapshot_unreadable


def _check_snapshot_claims(
    manifest: dict[str, Any],
    facts: SnapshotFacts,
    head: Head,
    problems: list[dict[str, Any]],
) -> None:
    """Compare the manifest's store id, key and head with the snapshot's, adding to ``problems``."""
    for claim, found in (
        ("store_id", facts.store_id),
        ("key_fingerprint", facts.key_fingerprint),
    ):
        if manifest[claim] != found:
            problems.append(
                {"problem": "claim_mismatch", "field": claim, "found": found}
            )
    if (facts.head.seq, facts.head.mac) != (head.seq, head.mac):
        problems.append(
            {
                "problem": "claim_mismatch",
                "field": "head",
                "found": {"seq": facts.head.seq, "mac": facts.head.mac},
            }
        )


def given_keys(files: Sequence[Path], bundle: Path) -> dict[str, bytes]:
    """The keys in the files a user named with ``--key-file``, by
    fingerprint: exports of `key export` and key files, read as `key import`
    reads them (`key_lifecycle.read_key_file`). Raises `BackupError` for one
    that cannot be read, names another store than the bundle, or is the
    bundle's own.

    Such a key counts as one the keys directory holds: the user vouches for
    it by naming it, as `key import` takes it, and a restore files it there.
    A key out of the bundle itself vouches for nothing the bundle does not
    say already, and has its own flag (``--trust-bundle-key``)."""
    from .key_lifecycle import _ImportFileError, read_key_file

    keys: dict[str, bytes] = {}
    if not files:
        return keys
    try:
        store_id = str(_backup.read_manifest(bundle)["store_id"])
    except _backup._ManifestProblem:
        return keys
    for file in files:
        with contextlib.suppress(OSError):
            if any(
                os.path.samefile(place, bundle)
                for place in Path(file).resolve().parents
            ):
                raise _backup.BackupError(
                    f"{file} is in the bundle, so it shows nothing the bundle does "
                    "not say itself: a bundle kept where only you can write is "
                    "restored with --trust-bundle-key"
                )
        try:
            claimed, found = read_key_file(Path(file))
        except (OSError, _ImportFileError) as exc:
            raise _backup.BackupError(f"cannot take a key from {file}: {exc}") from exc
        if claimed is not None and claimed != store_id:
            raise _backup.BackupError(
                f"{file} holds a key of store {claimed}, and the bundle is of store "
                f"{store_id}"
            )
        keys.update({fingerprint(key): key for key in found})
    return keys


def _scratch_keys(
    manifest: dict[str, Any],
    facts: SnapshotFacts,
    *,
    live_ring: KeyRing,
    given: Mapping[str, bytes],
    bundle_ring: KeyRing,
    scratch_ring: KeyRing,
    report: dict[str, Any],
    problems: list[dict[str, Any]],
) -> dict[str, tuple[bytes, str]]:
    """Find each key the snapshot names and file it in the scratch ring, adding to ``report["keys"]`` and ``problems``; returns the keys found, by fingerprint, with where."""
    # The keys directory first: a key it holds is one this host already
    # trusts, and the report says so; then a key the user named (`given_keys`).
    # A key found only in the bundle
    # comes with the bundle and is worth what the bundle is.
    keys: dict[str, tuple[bytes, str]] = {}
    wanted = dict.fromkeys((*facts.key_fingerprints, str(manifest["key_fingerprint"])))
    for fp in wanted:
        source: str | None = None
        key = live_ring.key_for_fingerprint(fp)
        if key is not None:
            source = "keys_dir"
        elif fp in given:
            key, source = given[fp], "key_file"
        else:
            key = bundle_ring.key_for_fingerprint(fp)
            source = "bundle" if key is not None else None
        report["keys"].append({"fingerprint": fp, "source": source})
        if key is None or source is None:
            problems.append({"problem": "key_absent", "fingerprint": fp})
            continue
        keys[fp] = (key, source)
        _backup._write_private(scratch_ring.retired_path(fp), key)
        if fp == facts.key_fingerprint:
            _backup._write_private(scratch_ring.current_path(), key)
    return keys


def _check_keys_and_signature(
    manifest: dict[str, Any],
    facts: SnapshotFacts,
    keys: dict[str, tuple[bytes, str]],
    report: dict[str, Any],
    problems: list[dict[str, Any]],
) -> None:
    """Flag a foreign segment and read the manifest's signature, setting ``report["manifest_mac"]`` and adding to ``problems``."""
    # The snapshot's log is checked under every key found, so a
    # segment under a key only the bundle carries verifies whatever
    # comes before it. The live store reads a segment whose key this
    # host does not hold, after one its key signs, as rows written
    # into its history without its key (`foreign_segment`), and so
    # does this check: otherwise a writer of the bundle could rekey
    # the owner's snapshot to a key of their own, add rows, and have
    # the log read `ok` and the bundle wait only on --trust-bundle-key.
    # An --include-key bundle on a machine that holds none of its keys
    # has no held segment and is not affected.
    held_seen = False
    for fp in facts.key_fingerprints:
        found_key = keys.get(fp)
        if found_key is None:
            continue
        if found_key[1] != "bundle":
            held_seen = True
        elif held_seen:
            problems.append({"problem": "foreign_segment", "fingerprint": fp})
    signing = keys.get(str(manifest["key_fingerprint"]))
    if "mac" not in manifest:
        report["manifest_mac"] = "absent"
        problems.append({"problem": "manifest_unsigned"})
    elif signing is None:
        report["manifest_mac"] = _backup.UNVERIFIABLE
    elif not same_mac(_backup.manifest_mac(signing[0], manifest), str(manifest["mac"])):
        report["manifest_mac"] = "mismatch"
        problems.append({"problem": "manifest_mac_mismatch"})
    elif signing[1] == "bundle":
        # The MAC holds, under a key the bundle itself supplied: anyone
        # who can write the bundle can remake it under a key of their
        # own and sign it so. It proves the bundle is whole, not that
        # this store's key holder wrote it.
        report["manifest_mac"] = _backup.SELF_SIGNED
        problems.append(
            {
                "problem": "manifest_self_signed",
                "fingerprint": str(manifest["key_fingerprint"]),
            }
        )
    else:
        report["manifest_mac"] = _backup.OK


def _here_only(exc: Exception) -> bool:
    """Whether a check failed for this machine's reasons and not the
    bundle's: no room for what it writes (a full disk or a quota, SQLite's
    own word for one), or an admission deadline a busy machine missed."""
    if isinstance(exc, StoreRefusedError):
        return exc.timed_out
    if isinstance(exc, sqlite3.Error):
        code = getattr(exc, "sqlite_errorcode", None)
        return isinstance(code, int) and code & 0xFF == sqlite3.SQLITE_FULL
    return isinstance(exc, OSError) and exc.errno in _NO_ROOM


def _not_checked(report: dict[str, Any], exc: Exception) -> dict[str, Any]:
    """The report of a check that could not run here, which says nothing of
    the bundle: ``unverifiable``, and `backup restore` waits for a check
    that ran."""
    snapshot = next(
        (f["size"] for f in report["files"] if f["name"] == _backup.SNAPSHOT_NAME), 0
    )
    if isinstance(exc, StoreRefusedError):
        advice = "the machine is busy or its disk is slow: run it again"
    else:
        advice = (
            f"it works on a copy and needs about {2 * snapshot // 1_000_000 + 1} MB "
            "free in the temporary directory: make room there, or name another "
            "one in TMPDIR"
        )
    report["problems"].append(
        {
            "problem": _backup.NOT_CHECKED,
            "detail": f"the bundle cannot be checked here ({exc}); {advice}",
        }
    )
    report["status"] = _backup._verdict(report["problems"], _backup.UNVERIFIABLE)
    return report


def unchecked_rows(report: Mapping[str, Any]) -> list[dict[str, Any]] | None:
    """What a restore of a verified bundle takes unchecked, or None when the
    bundle must not be restored: ``[]`` for one that verifies, else the runs
    of rows whose key is held nowhere, each ``{first_seq, last_seq,
    key_fingerprint}``, when they are all that is missing.

    A store opened once without its key (its directory copied to another
    machine, a home restored without the keys) goes on under a new key, and
    the rows before it can be checked by nobody again: `log verify` reads
    the live store ``unverifiable``, and so it reads every bundle made
    since. Refused for that, no bundle of such a store could ever be put
    back, though the manifest's signature covers the snapshot's hash: under
    a key the keys directory holds it shows the file is the one this store's
    key holder saved, those rows as they stood then. What it cannot show is
    who wrote them, which the live store cannot show either.

    So the signature must hold, under a held key or under the bundle's own
    (which waits on ``trust_bundle_key``, `backup.restore_bundle`), and the
    log must read no worse than ``unverifiable``: an unheld key that follows
    a held one, or one past the origin anchor, is a ``foreign_segment`` and
    reads ``tampered``."""
    log = report["log"]
    if log is None or report["manifest_mac"] not in (_backup.OK, _backup.SELF_SIGNED):
        return None
    status = _backup._verdict(report["problems"], str(log["status"]))
    if status not in (_backup.OK, _backup.UNVERIFIABLE):
        return None
    return [
        {name: segment[name] for name in ("first_seq", "last_seq", "key_fingerprint")}
        for segment in log["segments"]
        if segment["status"] == _backup.UNVERIFIABLE
    ]
