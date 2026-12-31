"""`bettermemory tombstones` — inspect and prune the tombstone audit log."""

from __future__ import annotations

import argparse
import sqlite3
import sys
from functools import partial
from typing import Any

from .._printable import printable
from ..models import utcnow, validate_scope
from .._response import isoformat
from ._common import MAX_DAYS, cli_context, cli_recorder, typed_id


def add_subparser(
    sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> argparse.ArgumentParser:
    """Register the ``tombstones`` subparser (with list/prune sub-subparsers)."""
    help_text = (
        "Inspect, restore, and prune the tombstone (removed-memory) "
        "audit log. Subcommands: list, restore, prune."
    )
    parser = sub.add_parser("tombstones", help=help_text, description=help_text)
    tombstones_sub = parser.add_subparsers(dest="tombstones_cmd")

    tlist_help = "Print all tombstones with removal metadata."
    tlist_parser = tombstones_sub.add_parser(
        "list", help=tlist_help, description=tlist_help
    )
    tlist_parser.add_argument(
        "--json",
        action="store_true",
        help="Emit JSON instead of human-readable text.",
    )
    tlist_parser.add_argument(
        "--scope",
        action="append",
        default=[],
        metavar="SCOPE",
        help=(
            "Filter to tombstones tagged with at least one of the given "
            "scopes. Repeat to widen the filter."
        ),
    )

    trestore_help = (
        "Bring a tombstoned memory back to the active set by id. Strips "
        "removal metadata and preserves original timestamps."
    )
    trestore_parser = tombstones_sub.add_parser(
        "restore", help=trestore_help, description=trestore_help
    )
    trestore_parser.add_argument(
        "id",
        type=typed_id,
        metavar="ID",
        help="Id of the tombstoned memory to restore.",
    )
    trestore_parser.add_argument(
        "--json",
        action="store_true",
        help="Emit JSON instead of human-readable text.",
    )

    tprune_help = (
        "Forget the memories removed more than --older-than days ago: the "
        "tombstone goes, and so does every version of the record on the "
        "signed log, so nothing in the store can restore it. What earlier "
        "prunes left of a record on the log goes too. Backups and exports "
        "made before keep it. Active memories are unaffected. Default value "
        "comes from config.toml `behavior.tombstone_retention_days`; if "
        "that's 0 (the default), --older-than is required."
    )
    tprune_parser = tombstones_sub.add_parser(
        "prune", help=tprune_help, description=tprune_help
    )
    tprune_parser.add_argument(
        "--older-than",
        type=int,
        default=None,
        metavar="DAYS",
        help=(
            "Cutoff in days. Tombstones whose `removed` timestamp is older "
            "than this are deleted. Required if no default is configured."
        ),
    )
    tprune_parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print what would be pruned and prune nothing.",
    )
    tprune_parser.add_argument(
        "--json",
        action="store_true",
        help="Emit JSON instead of human-readable text.",
    )
    return parser


def run(
    args: argparse.Namespace,
    *,
    root_parser: argparse.ArgumentParser,
    sub_parser: argparse.ArgumentParser,
) -> None:
    """Dispatch handler for ``bettermemory tombstones``.

    ``root_parser`` is forwarded into ``_cli_tombstones_list`` /
    ``_cli_tombstones_restore`` / ``_cli_tombstones_prune`` so validation
    failures (a malformed ``--scope``, an unknown restore id, the missing
    ``--older-than`` default) surface through ``parser.error(...)`` with the
    root prog prefix; ``sub_parser`` is used for ``.print_help()`` when a bare
    ``bettermemory tombstones`` is invoked.
    """
    if args.tombstones_cmd == "list":
        _cli_tombstones_list(
            json_out=args.json, scopes=args.scope or None, parser=root_parser
        )
        return
    if args.tombstones_cmd == "restore":
        _cli_tombstones_restore(
            memory_id=args.id, json_out=args.json, parser=root_parser
        )
        return
    if args.tombstones_cmd == "prune":
        _cli_tombstones_prune(
            older_than_days=args.older_than,
            dry_run=args.dry_run,
            json_out=args.json,
            parser=root_parser,
        )
        return
    sub_parser.print_help()
    raise SystemExit(2)


def _cli_tombstones_list(
    *,
    json_out: bool,
    scopes: list[str] | None,
    parser: Any = None,
) -> None:
    """`bettermemory tombstones list`: print the removed memories, and the
    facts held because what replaced them was removed. `tombstones restore`
    puts either back, and no other command names the second kind."""
    import json as _json

    from .. import standing as _standing
    from ..models import first_summary_line

    ctx = cli_context()
    store = ctx.store
    if scopes:
        # `validate_scope` raises ValueError on a malformed --scope
        # (uppercase, spaces, illegal chars). Route it through
        # `parser.error(...)` for a clean `bettermemory: error: …` + exit
        # 2 instead of an uncaught traceback that leaks internal paths —
        # mirroring `_cli_export`. The `parser is None` fallback (direct
        # callers / tests) re-raises so programmatic callers still see the
        # exception.
        try:
            scopes = [validate_scope(s) for s in scopes]
        except ValueError as exc:
            if parser is not None:
                parser.error(str(exc))
            raise
    summaries = store.list_tombstones(scopes=scopes)
    held = [
        memory
        for memory in store.get_many(sorted(_standing.uncovered_ids(store)))
        if not scopes or set(scopes) & set(memory.scopes)
    ]

    if json_out:
        sys.stdout.write(
            _json.dumps(
                [
                    {
                        "id": s.id,
                        "scopes": s.scopes,
                        "summary": s.summary,
                        "created": isoformat(s.created),
                        "removed": isoformat(s.removed),
                        "removed_reason": s.removed_reason,
                        "removed_session": s.removed_session,
                    }
                    for s in summaries
                ]
                + [
                    {
                        "id": m.id,
                        "scopes": m.scopes,
                        "summary": first_summary_line(m.body),
                        "created": isoformat(m.created),
                        "removed": None,
                        "removed_reason": None,
                        "removed_session": None,
                        "held": True,
                    }
                    for m in held
                ],
                indent=2,
            )
            + "\n"
        )
        return

    if summaries:
        sys.stdout.write(f"Tombstones ({len(summaries)}):\n")
    elif not held:
        sys.stdout.write("No tombstones.\n")
    # A memory's own words and an agent's reason, so nothing in them reaches
    # the terminal as a control sequence.
    for s in summaries:
        sess = s.removed_session or "<no session>"
        removal = (
            f"  {s.id} [removed={isoformat(s.removed)}, "
            f"session={sess}] {','.join(s.scopes)}: {s.summary}"
        )
        sys.stdout.write(f"{printable(removal)}\n")
        sys.stdout.write(f"{printable(f'    reason: {s.removed_reason}')}\n")
    if held:
        sys.stdout.write(
            f"Held, because the memory that replaced them was removed ({len(held)}); "
            "`tombstones restore ID` puts one back in force:\n"
        )
    for m in held:
        line = f"  {m.id} {','.join(m.scopes)}: {first_summary_line(m.body)}"
        sys.stdout.write(f"{printable(line)}\n")


def _cli_tombstones_restore(
    *,
    memory_id: str,
    json_out: bool,
    parser: Any,
) -> None:
    """`bettermemory tombstones restore <id>` — un-tombstone a memory.

    Wraps `store.restore`, routing its KeyError-family failures (invalid/unknown id,
    or an id that's already active) and the malformed-frontmatter / disk-error
    cases through `parser.error` for a clean `bettermemory: error: …` + exit 2
    instead of an uncaught traceback — mirroring `_cli_tombstones_list`. The
    `parser is None` fallback (direct callers / tests) re-raises so
    programmatic callers still see the exception.
    """
    import json as _json

    from ..store import MemoryNotFoundError, NotTombstonedError
    from ..store_schema import absent_text

    from .. import standing as _standing
    from ..admission import EVERY_RECORD
    from ..in_force import in_force
    from ..handlers.restore import TrustStrip, restore_with_trust_check
    from ..handlers.rules_broken import command_lines, rules_broken
    from ..handlers.slots import check_restore
    from .project_cmd import read_model

    ctx = cli_context()
    store = ctx.store
    model = read_model(ctx)
    check = partial(check_restore, store, model)
    try:
        if _standing.uncovered_ids(store, [memory_id]):
            # Active, and held because its replacement was removed: nothing
            # to restore but its place in force (`handlers.uncovered`).
            with store.batch():
                memory, strip = store.load_one(memory_id), TrustStrip()
                check(memory)
                _standing.bring_back(store, [memory_id])
        else:
            # What the record says is checked again before it comes back.
            memory, strip = restore_with_trust_check(store, memory_id, check=check)
    except (MemoryNotFoundError, NotTombstonedError) as exc:
        # A KeyError's str() is its message quoted, as a key is printed.
        if parser is not None:
            parser.error(absent_text(exc))
        raise
    except (ValueError, OSError) as exc:
        if parser is not None:
            parser.error(str(exc))
        raise
    # A creation-side event: the provenance derivation at `index.rebuild` reads a restore as this
    # host re-admitting the record, and a restore that recorded nothing
    # read as unaccounted on the next rebuild.
    cli_recorder(ctx, attribution="cli_tombstones_restore").record(
        "restore",
        id=memory.id,
        scopes=list(memory.scopes),
        **strip.event_fields(),
    )

    # A standing memory restored with nothing replacing it is held out of
    # force until an agent's memory_update reads it (ENG-200).
    held = bool(_standing.held_ids(store, [memory.id]))
    broken = rules_broken(store, ctx.config, model, memory, restored=True)
    newer = in_force(store, [memory.id], EVERY_RECORD)[memory.id]
    if json_out:
        payload: dict[str, Any] = {"id": memory.id, "scopes": memory.scopes}
        if strip.any:
            payload["trust_stripped"] = strip.to_dict()
        if held:
            payload["held"] = True
        if broken:
            payload["standing"] = broken
        if newer.history:
            payload["superseded_by"] = [newer.id]
        sys.stdout.write(_json.dumps(payload, indent=2) + "\n")
        return
    sys.stdout.write(f"Restored {memory.id} [{','.join(memory.scopes)}]\n")
    if newer.history:
        sys.stdout.write(
            f"  {newer.id} replaced it and still does, so sessions are given that "
            "one. If this one holds again, remove the other, or save it anew\n"
        )
    if held:
        sys.stdout.write(
            "  held out of force until an agent reads it against the rules in "
            f'force: memory_update(id="{memory.id}", standing=<0 to 1>)\n'
        )
    for line in command_lines(broken):
        sys.stdout.write(f"  {line}\n")
    if strip.any:
        sys.stdout.write(
            f"  dropped {len(strip.claims)} claim(s) and "
            f"{len(strip.verified_paths)} attested path(s) that no longer hold; "
            "verification cleared\n"
        )


def _cli_tombstones_prune(
    *,
    older_than_days: int | None,
    dry_run: bool,
    json_out: bool,
    parser: Any,
) -> None:
    """`bettermemory tombstones prune`: forget old removals."""
    import json as _json
    from datetime import timedelta

    from ..store_forget import has_residue, leftover_ids
    from ..store_schema import PairedStoreError

    ctx = cli_context()
    days = (
        older_than_days
        if older_than_days is not None
        else ctx.config.behavior.tombstone_retention_days
    )
    if days is None or days <= 0:
        # Hard refusal — pruning everything by accident would be a foot-gun.
        if older_than_days is not None:
            parser.error(
                f"--older-than {older_than_days}: 1 day is the least, so that no "
                "call forgets every removed memory at once."
            )
        parser.error(
            "--older-than is required (no default configured). Pass an "
            "explicit cutoff in days, or set "
            "`behavior.tombstone_retention_days` in config.toml."
        )
    if days > MAX_DAYS:
        parser.error(f"--older-than is at most {MAX_DAYS} days, got {days}")
    cutoff = timedelta(days=days)

    store = ctx.store

    if dry_run:
        # Use load_tombstones to inspect; don't call prune which deletes.
        now = utcnow()
        candidates = [t for t in store.load_tombstones() if t.removed < (now - cutoff)]
        ids = [t.id for t in candidates]
        leftover = leftover_ids(store.conn)
        if json_out:
            sys.stdout.write(
                _json.dumps(
                    {
                        "would_delete": ids,
                        "would_erase_from_log": leftover,
                        "cutoff_days": days,
                    },
                    indent=2,
                )
                + "\n"
            )
            return
        if leftover:
            sys.stdout.write(
                f"Would erase what the log still holds of {len(leftover)} "
                f"record(s) pruned earlier.\n"
            )
        if not ids:
            sys.stdout.write(f"No tombstones older than {days} days.\n")
            return
        sys.stdout.write(
            f"Would delete {len(ids)} tombstone(s) older than {days} days:\n"
        )
        for t in candidates:
            line = f"  {t.id} [removed={isoformat(t.removed)}]: {t.removed_reason}"
            sys.stdout.write(f"{printable(line)}\n")
        sys.stdout.write("(Dry run — re-run without --dry-run to apply.)\n")
        return

    # The prune commits in chunks (`Store.prune_tombstones`). One that
    # fails part way keeps what its earlier chunks pruned, and the ids it
    # pruned are not returned, so the count is unknown; the tombstones
    # left are still past the cutoff, and running it again prunes them.
    try:
        pruned_ids = store.prune_tombstones(cutoff)
        swept = store.forget_pruned()
        owed = has_residue(store)
    except PairedStoreError as exc:
        sys.stderr.write(f"bettermemory tombstones prune: {exc}\n")
        raise SystemExit(1) from exc
    except sqlite3.Error as exc:
        sys.stderr.write(
            f"bettermemory tombstones prune: stopped part way ({exc}). The "
            f"tombstones pruned before it stopped stay pruned; how many is "
            f"not known. Run it again to prune the rest.\n"
        )
        raise SystemExit(1) from exc
    if json_out:
        sys.stdout.write(
            _json.dumps(
                {
                    "deleted": pruned_ids,
                    "erased_from_log": swept,
                    "freed_space_cleared": not owed,
                    "cutoff_days": days,
                },
                indent=2,
            )
            + "\n"
        )
        return
    if owed:
        sys.stdout.write(
            "The store's file is not cleared yet of what was forgotten: another "
            "program held it, or its disk has less free space than the store "
            "needs for a copy of itself. Words of it can still stand in unused "
            "parts of the file. Run this again to clear it.\n"
        )
    if swept:
        sys.stdout.write(
            f"Erased what the log still held of {len(swept)} record(s) pruned "
            f"earlier.\n"
        )
    if not pruned_ids:
        sys.stdout.write(f"No tombstones older than {days} days.\n")
        return
    sys.stdout.write(
        f"Deleted {len(pruned_ids)} tombstone(s) older than {days} days:\n"
    )
    for memory_id in pruned_ids:
        sys.stdout.write(f"  {memory_id}\n")
