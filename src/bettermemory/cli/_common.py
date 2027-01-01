"""Shared helpers for the CLI subcommand modules.

Folds the duplicated ``load_config()`` plus store-open pattern that
every ``_cli_*`` handler used to repeat (audit finding M8). One call to
:func:`cli_context` returns the resolved ``Config``, the storage
directory ``Path``, and the store opened there, the three
fixtures every subcommand needs.

Kept minimal: no logging configuration, no I/O beyond the config read.
The serve / ui subcommands need extra setup (``logging.basicConfig``,
extras imports) that doesn't belong here.
"""

from __future__ import annotations

import argparse
import contextlib
import logging
import os
import select
import sqlite3
import stat
import sys
from collections.abc import Iterator
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import TYPE_CHECKING, NoReturn

from .._paths import PathRefusedError
from ..config import Config, load_config
from ..log import KeyUnreadableError
from ..store import (
    STORE_FILENAME,
    Store,
    StoreRefusedError,
    UnmigratedV8DirectoryError,
    refuse_unmigrated_v8,
)

if TYPE_CHECKING:
    from ..events import Recorder
    from ..membership_migrate import MigrationReport

log = logging.getLogger("bettermemory.membership")


#: The most days an option takes: a hundred years, inside what a date holds.
MAX_DAYS = 36_500


def whole_days(text: str) -> int:
    """An option's number of days, 1 to `MAX_DAYS` (an argparse ``type``)."""
    try:
        value = int(text)
    except ValueError:
        raise argparse.ArgumentTypeError(
            f"not a whole number of days: {text!r}"
        ) from None
    if not 1 <= value <= MAX_DAYS:
        raise argparse.ArgumentTypeError(f"DAYS must be 1 to {MAX_DAYS}, got {value}")
    return value


def typed_id(text: str) -> str:
    """The record id an argument gives (an argparse ``type``). One typed in
    lower case, as a mirror's file names spell it, is the same id; what is no
    id goes on as it is, for the command to refuse in its own words."""
    from ..models import is_valid_ulid

    upper = text.upper()
    return upper if is_valid_ulid(upper) else text


def blackhole_stdout() -> None:
    """Point stdout's descriptor at /dev/null after the reader went away,
    so the interpreter's own flush at exit does not fail again and
    overrule the exit code (the recipe from the `signal` docs' SIGPIPE
    note; the hook client points `sys.stdout` at a /dev/null file object
    instead). Silent when stdout has no real descriptor (a capture object,
    an embedding host)."""
    try:
        fd = sys.stdout.fileno()
        devnull = os.open(os.devnull, os.O_WRONLY)
    except (AttributeError, OSError, ValueError):
        return
    try:
        os.dup2(devnull, fd)
    except OSError:
        pass
    finally:
        os.close(devnull)


def end_quietly_without_a_reader(exc: BrokenPipeError) -> NoReturn:
    """End the command with exit 1 and no traceback when what broke is its own
    stdout, whose reader left early (``| head``); raise any other as it came."""
    if not _reader_left():
        raise exc
    blackhole_stdout()
    raise SystemExit(1) from None


def _reader_left() -> bool:
    """Whether stdout's reader is gone. A second write tells it only while
    bytes are still buffered, and a long text passes the buffer by, so the
    descriptor is asked as well."""
    try:
        sys.stdout.write("")
        sys.stdout.flush()
    except BrokenPipeError:
        return True
    if sys.platform == "win32":  # no `poll` there
        return False
    try:
        poll = select.poll()
        poll.register(sys.stdout.fileno(), select.POLLOUT)
        met = poll.poll(0)
    except (OSError, ValueError):
        return False
    return any(event & (select.POLLERR | select.POLLHUP) for _, event in met)


# ---------------------------------------------------------------------------
# The read-only commands' store
# ---------------------------------------------------------------------------


def _refuse(parser: argparse.ArgumentParser, message: str, exit_code: int) -> NoReturn:
    """End the command with `message` on stderr and `exit_code`: a usage
    error (`parser.error`, which prints the usage line and exits 2) when
    the code is 2, else the message alone."""
    if exit_code == 2:
        parser.error(message)
    sys.stderr.write(f"{parser.prog}: error: {message}\n")
    raise SystemExit(exit_code)


def read_only_store_path(
    parser: argparse.ArgumentParser, *, exit_code: int = 2
) -> Path:
    """The store file a read-only command reads, resolved from the config
    the daemon loads, without its first-run write.

    `load_config` creates a default config.toml where none exists, which a
    command documented as read-only must not do; ``create=False`` reads a
    missing file as the defaults and still applies the organisation-managed
    file's pins, so the store named is the one the daemon serves. A config
    that does not load ends the command with the loader's message, which
    names the file, and `exit_code` (2 by default, the code these commands
    give for "no store"), not with a traceback whose exit 1 each of them
    documents as something else."""
    try:
        config = load_config(create=False)
    except (ValueError, OSError) as exc:
        _refuse(parser, f"the config does not load: {exc}", exit_code)
    try:
        return config.resolved_directory() / STORE_FILENAME
    except PathRefusedError as exc:
        _refuse(parser, str(exc), exit_code)


def open_read_only(
    parser: argparse.ArgumentParser,
    path: Path,
    *,
    exit_code: int = 2,
    named: bool = False,
) -> Store:
    """The store at `path`, opened for reading: ``read_only=True``, so
    a missing key is reported, never replaced, no rekey row is written,
    and nothing is written to the file or beside it
    (`store_schema.connect_read_only`: no WAL switch, no chmod, no added
    table, no ``-wal`` or ``-shm`` left behind; a closed WAL-mode store
    is read from a private copy). A file every opener refuses
    (`store_schema.StoreRefusedError`) is refused here in the same words. No
    file at `path` is a usage error; a file that is not a
    store this build reads (not a database, no meta table, a store id or
    schema it refuses), or one in a directory this account cannot search,
    ends the command with the reason and `exit_code` rather than a
    traceback. The file is looked up with `stat`, not `Path.is_file`,
    which raises PermissionError there on Python 3.11 to 3.13 and answers
    False on 3.14: the same store gave a traceback on one Python and "no
    store" on the other.

    A file inside a backup bundle (`BETTERMEMORY_DIR` naming the bundle)
    is refused the same way (`backup.bundle_refusal`, which says to copy
    the file out first), as every command refuses it: this open leaves
    the snapshot as it is, but a bundle is checked with `backup verify`,
    and a writing command's open would rewrite the snapshot's header.
    `named` says the user gave the file on the command line, which chooses
    the remedy for one with other names.

    A store a restore holds is not read: the open takes the restore lock
    shared, and keeps every restore off until the store closes
    (`restore_lock.reading`), so a restore cannot run between the
    command's reads either. While one runs the command ends with ``<store>
    is not opened: a restore is running; try again when it has finished``
    and exit 75 (`restore_lock.RESTORE_RUNNING_STATUS`), whatever
    `exit_code` is, so `log verify` does not call a healthy restore
    tampered, and a gate on it tells the two apart."""
    from ..backup import bundle_refusal
    from ..restore_lock import RESTORE_RUNNING_STATUS, RestoreRunningError

    try:
        mode = path.stat().st_mode
    except (FileNotFoundError, NotADirectoryError):
        parser.error(f"no bettermemory 9 store at {path}")
    except OSError as exc:
        _refuse(parser, f"cannot read the store at {path}: {exc}", exit_code)
    if not stat.S_ISREG(mode):
        parser.error(f"no bettermemory 9 store at {path}")
    refusal = bundle_refusal(path, named=named)
    if refusal is not None:
        _refuse(parser, refusal, exit_code)
    try:
        return Store.open(path, read_only=True)
    except RestoreRunningError as exc:
        _refuse(parser, str(exc), RESTORE_RUNNING_STATUS)
    except (ValueError, sqlite3.DatabaseError, OSError) as exc:
        _refuse(parser, f"cannot read the store at {path}: {exc}", exit_code)


def exit_if_bundle_file(
    path: Path, *, exit_code: int = 1, prefix: str = "bettermemory"
) -> None:
    """End the command, before anything opens `path`, when it is a file of
    a backup bundle (`backup.bundle_refusal`): the refusal on stderr after
    `prefix`, and `exit_code`. For the paths with no parser to report
    through: the CLI's writing commands (`cli_context`), `serve` and
    the shim. The default, 1, is the code a writing command gives for a store it cannot open, as `exit_if_unmigrated_v8`
    gives for a directory it must not create one in."""
    from ..backup import bundle_refusal

    refusal = bundle_refusal(path)
    if refusal is None:
        return
    sys.stderr.write(f"{prefix}: {refusal}\n")
    raise SystemExit(exit_code)


def key_unreadable_line(exc: KeyUnreadableError, *, prefix: str) -> str:
    """The one line an owner's open that met a key file it cannot read
    ends a command with: the key file, what reading it said, that the
    store was not rekeyed over it, and what to do. It goes through
    `history.printable`: the reason quotes the target of a symbolic link,
    a name anyone who can write the keys directory chose, and a line
    break in it must not make the one line two."""
    from ..history import printable

    return printable(f"{prefix}: {exc}; make it readable and run the command again")


@contextlib.contextmanager
def exit_if_key_unreadable(
    *, exit_code: int = 1, prefix: str = "bettermemory"
) -> Iterator[None]:
    """End the command when the owner's open inside the block finds the
    store's key file there and unreadable (`log.KeyUnreadableError`: a
    permission, an I/O error, a symbolic link to a key or a key directory
    on a volume that is not mounted): `key_unreadable_line` on stderr and
    `exit_code`, not a traceback. The opener has rekeyed nothing by then;
    a missing key is not this error and is replaced as it always was.

    For the openers that rekey (`cli_context`, `open_owner_store`, which
    `serve`, the shim's in-process fallback and `up --foreground` reach,
    and `membership migrate`), each with its command's code for a store it
    cannot open: 1 by default, the code `cli_context` gives a bundle's
    store."""
    try:
        yield
    except KeyUnreadableError as exc:
        sys.stderr.write(key_unreadable_line(exc, prefix=prefix) + "\n")
        raise SystemExit(exit_code) from None


def open_owner_store(path: Path) -> Store:
    """`Store.open_or_create` at `path`, as the owner's process opens it
    for writing, with a key file it cannot read ending the command in one
    line and exit 1 (`exit_if_key_unreadable`) rather than a traceback,
    and so does a store file every opener refuses
    (`store_schema.StoreRefusedError`: one this build did not write, such as a
    repository's ``.claude-memory`` store whose ``meta`` is a view), and a
    directory whose bettermemory 8 store has not been imported, or whose
    import did not finish (`store_schema.UnmigratedV8DirectoryError`). The
    opener `cli_context` and `serve` share, and so the daemon's own: its line
    is the last of its log, which `up` and the hooks quote."""
    with exit_if_key_unreadable():
        try:
            return Store.open_or_create(path)
        except (StoreRefusedError, UnmigratedV8DirectoryError) as exc:
            sys.stderr.write(f"bettermemory: {exc}\n")
            raise SystemExit(1) from None


@dataclass(frozen=True)
class CliContext:
    """Resolved fixtures for a CLI subcommand invocation.

    The three fields cover the duplicated setup every ``_cli_*`` handler
    used to repeat by hand. ``frozen=True`` because the context is a
    snapshot — handlers that mutate state do so on ``store``, never on
    the context wrapper itself.
    """

    config: Config
    directory: Path
    store: Store


def cli_context(*, migrate: bool = True) -> CliContext:
    """Resolve the active config, storage directory, and Store.

    Replaces the ``config = load_config(); directory =
    config.resolved_directory(); store = Store(directory)`` triple that
    appeared in every CLI handler. Callers that only need a subset still
    pay the full triple — ``load_config`` re-reads the TOML on every
    call (it holds no cache), which is one small file parse per CLI
    invocation, nowhere near a hot path.

    With `migrate` (the default) the migration runs at open when a record
    has no home (`migrate_at_open`). `bettermemory membership import`
    passes False and runs it after its own homing, so the records its
    document names are homed by the document first.

    A store directory that is a backup bundle (`BETTERMEMORY_DIR` naming
    one) ends the command with exit 1 before the store is opened
    (`exit_if_bundle_file`): this opener rekeys and writes, so it would
    change the bundle's snapshot and fail its hash. `up --foreground`
    comes here too, so no daemon serves a bundle.

    A store whose key file is there and cannot be read ends the command
    the same way, in one line naming the file and why, with exit 1
    (`open_owner_store`): the opener refuses to rekey over it, and every
    command that comes here, the daemon among them, says so instead of
    printing a traceback. The daemon's line is the last of its log, which
    `up` and the hooks quote when it exits before answering.
    """
    config = load_config()
    directory = config.resolved_directory()
    exit_if_bundle_file(directory / STORE_FILENAME)
    # Entry point for every CLI command routed through here: the owner's
    # writing open. `bettermemory doctor` opens the store read-only
    # instead (`Store.open(..., read_only=True)`), so inspecting a store
    # cannot rekey it or re-spell the index it was asked to inspect.
    store = open_owner_store(directory / STORE_FILENAME)
    if migrate:
        try:
            migrate_at_open(store, config)
        except BaseException:
            store.close()
            raise
    return CliContext(config=config, directory=directory, store=store)


def read_only_context(parser: argparse.ArgumentParser) -> CliContext:
    """`cli_context` for a command that only reads: the same fixtures over
    the store as `open_read_only` opens it, so a mistyped directory is
    refused, not made into an empty store, and a key directory that is away
    for a moment is not answered with a new key."""
    path = read_only_store_path(parser)
    # A folder that cannot be looked into is refused by the open.
    with contextlib.suppress(OSError):
        try:
            refuse_unmigrated_v8(path)
        except UnmigratedV8DirectoryError as exc:
            _refuse(parser, str(exc), 2)
    store = open_read_only(parser, path)
    _reading.append(store)
    return CliContext(
        config=load_config(create=False), directory=path.parent, store=store
    )


#: The stores this process's commands read through `read_only_context`.
_reading: list[Store] = []


def close_what_was_read() -> None:
    """Close them, at the command's end: where an open file keeps its name
    (Windows), the private copy a closed store is read from goes with its
    connection."""
    while _reading:
        _reading.pop().close()


def migrate_at_open(store: Store, config: Config) -> None:
    """The migration's run at open (design 8.6): when a record has no
    home (the first open of an upgraded store, or a re-upgrade after a
    rollback, design 8.12), home every record before the command runs,
    and say so on stderr in one line. `bettermemory membership migrate`
    opens its store itself and never comes here, so its dry run is not
    preceded by a run. Without a machine id the command runs on the store
    as it is, after one warning (`run_migration_at_open`)."""
    report = run_migration_at_open(store, config, level=logging.WARNING)
    if report is None:
        return
    sys.stderr.write(
        f"bettermemory: membership migrated: {report.homed} records homed, "
        f"{len(report.proposals)} legacy questions opened\n"
    )


def run_migration_at_open(
    store: Store, config: Config, *, level: int = logging.INFO
) -> MigrationReport | None:
    """`membership_migrate.ensure_migrated` at an entry point's open
    (design 8.6): the report of a run that homed records, else None.

    A store opened without its key is left as it is, since the run's
    first write would raise: the owner's open hands one back for reading
    when it cannot claim the key ring, which is bound to another file
    holding the same store id (a copy beside its original). The next open
    that holds the key migrates it. When this process has no machine id
    (`location.process_machine` raises OSError: the state directory could
    not be opened), one line is logged at `level`, the store is left as it
    is, and the next open tries again. `cli_context` and `serve` pass
    WARNING; the default, INFO, is `recall_admission._open_store`'s."""
    from .. import location
    from ..membership_migrate import ensure_migrated, settle_at_open, unhomed
    from ..store_returned import ensure_backfilled, release_rewritten

    if not store.has_key:
        return None
    # The records an earlier build brought back into force, marked once
    # after step 2 (ENG-200); it needs the key, not the machine id.
    ensure_backfilled(store)
    release_rewritten(store)
    try:
        identity = location.process_machine()
    except OSError as exc:
        log.log(
            level,
            "membership migration not run for %s: no machine id (%s); the "
            "next open tries again",
            store.path,
            exc,
        )
        return None
    # The settle pass first (design 8.6, rc6): a legacy question an earlier
    # candidate opened on evidence that decides nothing closes as separate.
    settle_at_open(store, identity)
    if not unhomed(store):
        return None
    return ensure_migrated(store, identity, config=config)


def migration_line(report: MigrationReport) -> str:
    """The one log line of a run at open that homed records: its totals."""
    t = report.totals
    return (
        f"membership migrated: {report.homed} records homed ({t.memory_homes} "
        f"memories, {t.tombstone_homes} removed memories, {t.episode_homes} "
        f"episodes), {t.projects} projects, {t.checkouts} checkouts, "
        f"{t.proposals} legacy questions, {t.log_rows} log rows"
    )


def cli_recorder(
    ctx: CliContext,
    *,
    attribution: str,
    session_id: str | None = None,
    triggered_from: str = "",
) -> Recorder:
    """An event recorder for a CLI command that mutates the store.

    Mirrors the server's recorder construction (`builder.py`) so CLI
    writes land in the same audit log under the same telemetry posture:
    `[telemetry] enabled = false` turns the log off here too, and the
    rotation cap and verbatim-query redaction follow the same config.
    Every CLI path that creates or rewrites a memory records through
    this: a write or an update is a state row (`events.RowClass`), one a
    product module reads back, so a CLI mutation that recorded nothing
    would be missing from every reader of the log.

    `attribution` is required and must start with ``cli_``: a CLI run
    records under a throwaway session id, often under kinds a live client
    session also emits, and the attribution is what tells a reader of the
    log the two apart. The prefix is not checked here;
    `tests/test_cli_smoke.py` scans every call site. `session_id` lets a
    command reuse an id it already stamped (8.x's `consolidate` did, on
    its tombstones); no command passes one now, and the default mints a
    fresh one. `triggered_from` marks an
    out-of-process writer on every event (`AttributedRecorder` says why);
    only `bettermemory capture` sets it.
    """
    from ..events import Recorder
    from ..session import SessionState

    return Recorder(
        store=ctx.store,
        session_id=session_id or SessionState().session_id,
        enabled=ctx.config.telemetry.enabled,
        attribution=attribution,
        triggered_from=triggered_from,
    )


def parse_iso_cutoff(
    value: str,
    *,
    flag: str,
    far_future: str = "refuse",
) -> tuple[datetime, str]:
    """Parse an operator-supplied ISO timestamp, or exit 1 explaining why not.

    Used by `rollback --since`; 8.x's `consolidate
    --acknowledge-misses-before` shared it. It lives here rather than
    inline in its caller because the careful part is the edge cases: it
    accepts `Z` and explicit offsets, rejects naive input, and hints the
    same moment in UTC for one. Returns the parsed aware datetime
    plus its canonical UTC-`Z` rendering, so callers that persist the value all
    persist one representation.

    `flag` prefixes every message, so the error names the flag the
    operator actually typed.

    `far_future` is the one axis where the two callers genuinely
    differ, so it is a parameter rather than a hardcoded rule:

    * ``"refuse"`` — a far-future cutoff on `--acknowledge-misses-before`
      writes a marker that hides every audited event indefinitely, and
      the rollup then reads "clean" forever. A typo'd century is
      unrecoverable-looking, so refuse it up front.
    * ``"warn"`` — a far-future `--since` on a rollback selects NOTHING.
      The failure is visible in the very next line of output (a zero
      count) and nothing is destroyed, so a refusal would be noise
      where a warning is enough. The dangerous direction on a rollback
      is the ABSENT window, which the `--yes` gate covers instead.
    """
    from datetime import timedelta

    try:
        parsed = datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        sys.stderr.write(
            f"{flag}: invalid ISO timestamp "
            f"{value!r}. Expected e.g. '2026-05-25T05:25:35Z'.\n"
        )
        raise SystemExit(1) from None

    # Reject naive timestamps. A bare `2026-05-25T10:00:00` from a
    # non-UTC user produces a cutoff several hours off-by-zone with no
    # warning — the comparison is against aware datetimes, so the
    # discrepancy would only show up later as a confusing result set.
    # Forcing the user to spell out the offset (or write `Z`) makes the
    # assumption part of the input.
    if parsed.tzinfo is None:
        # The value as parsed, so a bare date is offered as its midnight and
        # a date with a time as that time.
        sys.stderr.write(
            f"{flag}: ISO timestamp {value!r} "
            f"is missing a UTC offset. Pass an explicit offset or "
            f"trailing `Z` (e.g. '{parsed.isoformat()}Z' for UTC, "
            f"or '2026-05-25T01:25:35-04:00' for an explicit "
            f"offset) so the cutoff isn't silently interpreted as "
            f"your local zone.\n"
        )
        raise SystemExit(1)

    now_utc = datetime.now(timezone.utc)
    far_future_grace = timedelta(hours=24)
    if parsed > now_utc + far_future_grace:
        if far_future == "refuse":
            sys.stderr.write(
                f"{flag}: cutoff {value!r} is more "
                f"than 24 hours in the future (now is "
                f"{now_utc.isoformat().replace('+00:00', 'Z')}). This is "
                f"almost always a typo — a year-2126 cutoff would silently "
                f"hide every audited event in the log indefinitely. Pass a "
                f"timestamp at or before "
                f"{(now_utc + far_future_grace).isoformat().replace('+00:00', 'Z')}.\n"
            )
            raise SystemExit(1)
        sys.stderr.write(
            f"{flag}: warning — {value!r} is more than 24 hours in the "
            f"future (now is {now_utc.isoformat().replace('+00:00', 'Z')}), "
            f"so nothing was written after it and the selection below "
            f"will be empty. This is almost always a typo'd year.\n"
        )

    # Normalise to UTC-Z so every persisted cutoff uses one
    # representation, regardless of which offset the caller passed.
    canonical = parsed.astimezone(timezone.utc).isoformat().replace("+00:00", "Z")
    return parsed, canonical
