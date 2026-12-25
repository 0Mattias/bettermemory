"""`bettermemory migrate` — one-shot data migrations."""

from __future__ import annotations

import argparse
import shlex
import sqlite3
import sys
import time
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from ..migrate_v8 import MigrationReport


def add_subparser(
    sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> argparse.ArgumentParser:
    """Register the ``migrate`` subparser (with the ``v8`` sub-subparser)."""
    help_text = (
        "One-shot data migrations. `migrate v8` reads a v8 store directory "
        "into a bettermemory 9 store."
    )
    parser = sub.add_parser("migrate", help=help_text, description=help_text)
    migrate_sub = parser.add_subparsers(dest="migrate_cmd")
    v8_help = (
        "Read a v8 store directory (memories, tombstones, episodes, every "
        "event shard and archive, conflicts, the ingest watermark) into a "
        "bettermemory 9 store, one SQLite file. The directory is never "
        "written. Close every version 8 session first. A run that was stopped "
        "is finished by running it again; a re-run imports what is new and "
        "names what 8.x changed since. Pending writes and proposals are dropped with a "
        "count; sidecars with no place in the store are left with a count; "
        "unknown files are named."
    )
    v8_parser = migrate_sub.add_parser("v8", help=v8_help, description=v8_help)
    v8_parser.add_argument(
        "--from",
        dest="source",
        type=str,
        default=None,
        metavar="DIR",
        help="The v8 store directory. Default: the resolved store directory.",
    )
    v8_parser.add_argument(
        "--to",
        dest="target",
        type=str,
        default=None,
        metavar="FILE",
        help=(
            "The store file to create or open. A store's file is always named "
            "memory.sqlite: any other name is the folder it goes in. Default: "
            "memory.sqlite inside the v8 directory. A file inside a backup bundle, or one with "
            "other names (hard links), is refused (exit 1)."
        ),
    )
    v8_parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Report what a run would import and write nothing.",
    )
    v8_parser.add_argument(
        "--json", action="store_true", help="Print the report as JSON."
    )
    return parser


def run(
    args: argparse.Namespace,
    *,
    root_parser: argparse.ArgumentParser,
    sub_parser: argparse.ArgumentParser,
) -> None:
    """Dispatch handler for ``bettermemory migrate``.

    ``root_parser`` is used for ``.error(...)`` so the program-name
    prefix on validation failures matches the pre-extraction output;
    ``sub_parser`` is used for ``.print_help()`` so a bare
    ``bettermemory migrate`` invocation prints the migrate-scoped help
    instead of the root help.
    """
    if args.migrate_cmd == "v8":
        _cli_migrate_v8(
            source=args.source,
            target=args.target,
            dry_run=args.dry_run,
            json_out=args.json,
            parser=root_parser,
        )
        return
    sub_parser.print_help()
    raise SystemExit(2)


def _cli_migrate_v8(
    *,
    source: str | None,
    target: str | None,
    dry_run: bool,
    json_out: bool,
    parser: argparse.ArgumentParser,
) -> None:
    """`bettermemory migrate v8` — a v8 directory into a bettermemory 9
    store. Exit 0 with the report; 2 on a source that is not a directory;
    1 when the store cannot be written, a store file inside a backup
    bundle among them, and a `--to` file with other names (hard links)
    (`backup.bundle_refusal`): the run opens and writes the store, which
    would change a bundle's snapshot and fail its hash. A key file that is
    there and cannot be read (`log.KeyUnreadableError`) is 1 too, in one
    line made printable as the other owner's openers make theirs.

    Without ``--from`` the run upgrades this machine's own bettermemory, so
    it also comments out the lines of config.toml 8.x wrote for settings
    9.0 no longer reads (`config_upgrade`), once the import is through; the
    report names them in place of the loader's warning for each."""
    import json as _json

    from ..backup import bundle_refusal
    from ..config import default_config_path, load_config
    from ..config_upgrade import plan, unused
    from ..history import printable
    from ..log import KeyUnreadableError
    from ..migrate_v8 import migrate
    from ..mirror import mirrored_store
    from ..store import STORE_FILENAME, Store, store_path as store_file_path

    try:
        upgrade = None if source else plan(default_config_path())
        idle = [] if source else unused(default_config_path())
        root = (
            Path(source).expanduser() if source else load_config().resolved_directory()
        )
    except (OSError, ValueError, TypeError) as exc:
        # Which folder to bring in is in there.
        sys.stderr.write(
            printable(
                f"migrate v8: the settings in {default_config_path()} cannot be "
                f"read: {exc}; mend or move that file, or name the folder with "
                "--from and --to"
            )
            + "\n"
        )
        raise SystemExit(1) from None
    if not root.is_dir():
        parser.error(f"--from: no v8 store directory at {root}")
    # As the store reads the path: a name that is not a store file's is a
    # folder that holds one.
    store_path = (
        store_file_path(Path(target).expanduser()) if target else root / STORE_FILENAME
    )
    if store_path.is_dir():
        sys.stderr.write(
            printable(
                f"migrate v8: {store_path} is a folder, where the store's file "
                "goes; move it aside and run this again"
            )
            + "\n"
        )
        raise SystemExit(1)
    refusal = bundle_refusal(store_path, named=target is not None)
    if refusal is not None:
        sys.stderr.write(f"migrate v8: {refusal}\n")
        raise SystemExit(1)
    try:
        report = migrate(root, store_path, dry_run=dry_run)
    except KeyUnreadableError as exc:
        # The owner's open met a key file it cannot read and rekeyed
        # nothing. Its reason can quote a symbolic link's target, a name
        # whoever can write the keys directory chose: through
        # `history.printable`, as `_common.key_unreadable_line` writes the
        # other openers' line, a line break in it cannot make the one line
        # two, nor an escape sequence reach the terminal.
        sys.stderr.write(printable(f"migrate v8: {exc}") + "\n")
        raise SystemExit(1) from None
    except (OSError, ValueError, sqlite3.Error) as exc:
        # A disk's error says nothing of what it left: nothing, where there
        # was no store.
        left = (
            "; no store was made, run it again when that is mended"
            if isinstance(exc, (OSError, sqlite3.Error))
            and not dry_run
            and not store_path.exists()
            else ""
        )
        sys.stderr.write(f"migrate v8: {exc}{left}\n")
        raise SystemExit(1) from None
    if upgrade is not None:
        if not dry_run:
            upgrade.write()
        report.config = upgrade
    report.unused = idle
    theirs = mirrored_store(root) if source and not dry_run else None
    if theirs is not None:
        with Store.open(store_path, allow_rekey=False) as store:
            if store.store_id == theirs:
                theirs = None
    if theirs is not None:
        # What `export --mirror` wrote of another store: its projects and
        # their boundaries are in that store's membership export, and a
        # record that has a project already gets none from there. A mirror of
        # this very store, which version 8 saved into since
        # (docs/upgrading.md), brings records this store has the projects for.
        sys.stderr.write(
            "migrate v8: the memories have no project yet. If the store they come "
            "from wrote its own with `bettermemory membership export`, run "
            "`bettermemory membership import FILE` now, before any session opens; "
            "else the next session gives them theirs. Where the background process "
            "runs, `bettermemory down` first: until it starts again no search "
            "shows them\n"
        )
    elif not dry_run:
        _give_projects(store_path, report)
    if not dry_run and (source or target):
        _say_whose(store_path)
    if json_out:
        sys.stdout.write(_json.dumps(report.to_dict(), indent=2) + "\n")
    else:
        sys.stdout.write(report.render_text())


def _say_whose(store_path: Path) -> None:
    """Say so when the store the memories went into is not the one a session
    here opens: with ``--from`` alone it is made in that folder."""
    from ..config import load_config
    from ..history import printable
    from ..store import STORE_FILENAME

    try:
        ours = load_config().resolved_directory()
    except (OSError, ValueError, TypeError):
        return
    if store_path.resolve() == (ours / STORE_FILENAME).resolve():
        return
    sys.stderr.write(
        printable(
            f"migrate v8: no session here opens {store_path}, and no other command: "
            f"the store in use is in {ours}. To bring the memories into that one, "
            f"run this again with `--to {shlex.quote(str(ours))}`"
        )
        + "\n"
    )


def _give_projects(store_path: Path, report: MigrationReport) -> None:
    """Give the records brought in their projects now, as the next session
    that opens the store would (`_common.run_migration_at_open`): a daemon
    that has the store open runs that at its start alone, and no search shows
    a record without one. What fails here is left to that session, and said
    in one line: the import itself is through."""
    from .. import location
    from ..config import load_config
    from ..migrate_v8 import placed
    from ..store import Store
    from ..membership_migrate import unhomed
    from ._common import run_migration_at_open

    started = time.perf_counter()
    try:
        with Store.open(store_path) as store:
            before = store.status()["log_rows"]
            run_migration_at_open(store, load_config())
            if unhomed(store):
                # Left without a word: no machine id, or no key.
                location.process_machine()
                raise ValueError("this machine cannot write to the store's log")
            after = store.status()
            report.log_rows = (report.log_rows or 0) + after["log_rows"] - before
            placed(store, report)
        report.size_bytes = store_path.stat().st_size
        report.seconds += time.perf_counter() - started
    except (OSError, ValueError, sqlite3.Error) as exc:
        sys.stderr.write(
            f"migrate v8: the memories are imported, but not yet given their "
            f"projects: {exc}; the next session does it, and `bettermemory down` "
            "first where the background process runs\n"
        )
