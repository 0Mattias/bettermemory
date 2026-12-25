"""The native program a platform wheel brings, and what this build has it do.

A store that syncs with the owner's other devices keeps a key this build does
not use, and what the syncs made of its memories, also after it left them. A forget there is signed with it, or the other devices would not take
it, so `Store.forget` and `tombstones prune` hand theirs to the program
(native `cli::forget_cmd`) with the store they have open and the directory its
keys are in. It writes one line of JSON: what it did, or why it did nothing.

An install without the program can hold such a store too, after one that had
it. Everything but a forget and a prune works there as before.
"""

from __future__ import annotations

import json
import subprocess
from collections.abc import Sequence
from pathlib import Path
from typing import TYPE_CHECKING, Any

from .store_schema import NotFoundError, PairedStoreError

if TYPE_CHECKING:
    from .store import Store

#: Beside this package, where a platform wheel puts it.
PROGRAM = Path(__file__).parent / "_bin" / "bettermemory-native"

#: How long one call may take. It waits 30 seconds for another writer, and a
#: forget reads the log and rewrites the file. A call that is stopped leaves
#: the store as it was before it, or forgotten and not cleared yet.
SECONDS = 300.0


class GaveUpError(OSError):
    """The program was stopped at its time limit. What it was asked may be
    done: a forget is, once its transaction is."""


class ChangedError(ValueError):
    """The memory was put again after it was read, by another session or a
    sync, and nothing was forgotten."""


def path() -> Path | None:
    """The program, or None where this install has none."""
    return PROGRAM if PROGRAM.is_file() else None


def forget(
    store: Store,
    memory_ids: Sequence[str],
    *,
    session: str | None,
    missing_ok: bool,
    read_at: str | None = None,
) -> dict[str, Any]:
    """Have it forget `memory_ids` in `store`: `forgotten`, `rows`,
    `unlinked` and `cleared`, the fields of `store_forget.Forgotten`, and
    what `failed` where the files were not cleared for another reason than
    another program that reads them.

    `read_at` is the row of the log that put the one memory as the caller
    read it (its ``log_mac``): where it stands at another by then, that is a
    ChangedError and nothing is forgotten."""
    words = ["--missing-ok"] if missing_ok else []
    if read_at is not None:
        words += ["--read-at", read_at]
    return _run(store, "forget", [*words, *memory_ids], session=session)


def prune(
    store: Store, days: int, *, session: str | None, dry_run: bool
) -> dict[str, Any]:
    """Have it forget what was removed more than `days` ago and every device
    has heard of: `forgotten`, `cleared`, why it `stopped` early where it did,
    and what stays: `unheard`, for the devices of `waits_for`, of which the
    last sync left those of `apart` with something else than this one, and
    `beside`, for the other side of a conflict."""
    words = ["--dry-run"] if dry_run else []
    return _run(store, "prune", ["--older-than", str(days), *words], session=session)


def _run(
    store: Store, word: str, words: Sequence[str], *, session: str | None
) -> dict[str, Any]:
    program = path()
    if program is None:
        raise PairedStoreError(
            "this store syncs with your other devices, or did, and this install "
            "of bettermemory has no sync to forget with. Nothing was forgotten. "
            "Install the release for your system again. While the store is still "
            "paired, you can also forget it on another of your devices."
        )
    args = [str(program), "sync", word, "--json", "--store", str(store.path)]
    args += ["--keys", str(store.keys_dir)]
    if session is not None:
        args += ["--session", session]
    try:
        done = subprocess.run(
            [*args, *words],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=SECONDS,
            check=False,
        )
    except subprocess.TimeoutExpired as exc:
        raise GaveUpError(
            "the native program did not come to an end, and was stopped"
        ) from exc
    try:
        said = json.loads(done.stdout)
    except ValueError:
        said = None
    if not isinstance(said, dict):
        last = done.stderr.decode("utf-8", "replace").strip().splitlines()[-1:]
        raise OSError(
            f"the native program ended with status {done.returncode} and no answer"
            + "".join(f": {line}" for line in last)
        )
    if "refused" in said:
        raise _refusal(str(said["refused"]), str(said.get("why", "")), words)
    return said


def _refusal(refused: str, why: str, words: Sequence[str]) -> Exception:
    """What the store raises for the same."""
    if refused == "NotFoundError":
        absent = next((word for word in words if word in why), why)
        return NotFoundError(absent)
    if refused == "ChangedError":
        return ChangedError(why)
    if refused == "NotOpened":
        return OSError(why)
    return ValueError(why)


__all__ = ["PROGRAM", "ChangedError", "GaveUpError", "forget", "path", "prune"]
