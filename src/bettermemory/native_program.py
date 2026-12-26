"""The native program a platform wheel brings (`hatch_build.py`), and what this
build has it do.

It answers two commands whole, `bettermemory sync` and `bettermemory device`
(`run`). An install without it says so and ends with 2.

A store that syncs with the owner's other devices keeps a key this build does
not use, and what the syncs made of its memories, also after it left them. A
forget there is signed with it, or the other devices would not take it, so
`Store.forget` and `tombstones prune` hand theirs to the program
(native `cli::forget_cmd`) with the store they have open and the directory its
keys are in. It writes one line of JSON: what it did, or why it did nothing.

An install without the program can hold such a store too, after one that had
it. Everything but a forget and a prune works there as before.
"""

from __future__ import annotations

import json
import os
import platform
import subprocess
import sys
from collections.abc import Sequence
from pathlib import Path
from typing import TYPE_CHECKING, Any, NoReturn

from .store_schema import NotFoundError, PairedStoreError

if TYPE_CHECKING:
    from .store import Store

#: Beside this package, where a platform wheel puts it.
PROGRAM = (
    Path(__file__).parent
    / "_bin"
    / ("bettermemory-native.exe" if os.name == "nt" else "bettermemory-native")
)

#: Where the program is told on Windows which store the settings choose, as it
#: reads them on POSIX alone (native `cli::sync_cmd`): the store's file and
#: the directory of its keys, or why there is none to open.
STORE_ENV = "BETTERMEMORY_SYNC_STORE"
KEYS_ENV = "BETTERMEMORY_SYNC_KEYS"
NO_STORE_ENV = "BETTERMEMORY_SYNC_NO_STORE"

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


def run(argv: list[str]) -> NoReturn:
    """`bettermemory sync ...` or `device ...`, its words handed to the native
    program as they stand."""
    program = path()
    if program is None:
        print(
            "bettermemory: this install has no sync. The release brings it for 64-bit "
            "Mac, Windows and Linux, on Intel, AMD and ARM chips "
            f"(this is {platform.system()} {platform.machine()}). Everything else works.",
            file=sys.stderr,
        )
        sys.exit(2)
    if os.name == "nt":
        _run_beside(program, argv)
    os.execv(program, [str(program), *argv])


def _run_beside(program: Path, argv: list[str]) -> NoReturn:
    """Run the program on this process's own streams and end as it does.
    Windows has no exec: there `os.execv` starts another process and ends this
    one at once, and whoever waits for this one waits no more."""
    import signal

    # Set anew each time: what this process was given is not the settings' word.
    told = (STORE_ENV, KEYS_ENV, NO_STORE_ENV)
    env = {name: value for name, value in os.environ.items() if name not in told}
    env.update(_place(quiet=argv[:2] == ["sync", "answer"]))
    if argv[:2] == ["device", "join"]:
        sys.stderr.write(_out_of_reach(sys.base_prefix))
        sys.stderr.flush()
    # Ctrl-C goes to both, and the program is the one that ends of it. That
    # this one takes no notice is not passed on to it.
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    try:
        code = subprocess.call([str(program), *argv], env=env)
    except OSError as exc:
        # No path, since another device can hear it.
        why = f"bettermemory: the native program does not start: {exc.strerror}"
        print(why, file=sys.stderr)
        sys.exit(2)
    # What a program ends with when it is ended is past what `sys.exit` takes.
    sys.exit(code - 2**32 if code >= 2**31 else code)


#: What Windows calls a junction, a folder that stands for another one.
_JUNCTION = 0xA0000003


def _out_of_reach(python: str) -> str:
    """What to do where no other device can start this one, as `python`, the
    folder of the Python it runs on, is a junction. uv makes one for each
    Python it brings, so that `3.13` is always the newest, and the ssh server
    of Windows 11 starts no program through one that a user made."""
    try:
        tag = getattr(os.lstat(python), "st_reparse_tag", 0)
    except OSError:
        return ""
    if tag != _JUNCTION:
        return ""
    return (
        "On Windows 11 other devices cannot reach this one yet: its ssh server starts "
        "no\nprogram through a link, and uv has put one before the Python of this "
        "install. To\nmend that, stop this with Ctrl-C and install it again with the "
        "whole version of\nPython:\n\n    uv tool install --reinstall --python "
        f"{platform.python_version()} bettermemory\n\n"
    )


def _place(*, quiet: bool) -> dict[str, str]:
    """Where the store is that the settings choose, or why there is none. It
    is found as `log verify` finds it, and neither made nor opened. With
    `quiet` no warning is passed on, since stderr goes to another device."""
    import argparse
    import contextlib
    import io

    from .cli._common import read_only_store_path
    from .store_schema import resolve_keys_dir

    parser = argparse.ArgumentParser(prog="bettermemory sync")
    said = io.StringIO()
    why = ""
    try:
        with contextlib.redirect_stderr(said):
            # With 2 the parser would add its usage.
            store = read_only_store_path(parser, exit_code=3)
            keys = resolve_keys_dir()
    except SystemExit:
        why = "the settings were not read"
    except (ValueError, OSError, RuntimeError) as exc:
        why = str(exc)
    warned, refused, last = said.getvalue().rpartition(f"{parser.prog}: error: ")
    if not quiet:
        sys.stderr.write(warned if refused else last)
    if why:
        return {NO_STORE_ENV: last.strip() if refused else why}
    return {STORE_ENV: str(store), KEYS_ENV: str(keys)}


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


__all__ = ["PROGRAM", "ChangedError", "GaveUpError", "forget", "path", "prune", "run"]
