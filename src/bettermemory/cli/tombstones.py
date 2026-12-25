"""`bettermemory tombstones` — inspect and prune the tombstone audit log."""

from __future__ import annotations

import argparse
import sqlite3
import sys
from functools import partial
from typing import TYPE_CHECKING, Any

from ..models import utcnow, validate_scope
from .._response import isoformat
from ._common import cli_context, cli_recorder

if TYPE_CHECKING:
    from ..store import Store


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


def _cli_tombstones_list(
    *,
    json_out: bool,
    scopes: list[str] | None,
    parser: Any = None,
) -> None:
    """`bettermemory tombstones list` — print removed memories."""
    import json as _json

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
                ],
                indent=2,
            )
            + "\n"
        )
        return

    if not summaries:
        sys.stdout.write("No tombstones.\n")
        return

    sys.stdout.write(f"Tombstones ({len(summaries)}):\n")
    for s in summaries:
        sess = s.removed_session or "<no session>"
        sys.stdout.write(
            f"  {s.id} [removed={isoformat(s.removed)}, "
            f"session={sess}] {','.join(s.scopes)}: {s.summary}\n"
            f"    reason: {s.removed_reason}\n"
        )


def _cli_tombstones_restore(
    *,
    memory_id: str,
    json_out: bool,
    parser: Any,
) -> None:
    """`bettermemory tombstones restore <id>` — un-tombstone a memory.

    The CLI counterpart of the `memory_restore` MCP tool, so a user on the
    lean default surface (`full_tool_surface = false`, where `memory_restore`
    isn't registered) can still recover a removed memory. Wraps
    `store.restore`, routing its KeyError-family failures (invalid/unknown id,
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
    from ..handlers.restore import TrustStrip, restore_with_trust_check
    from ..handlers.slots import check_restore
    from .project_cmd import read_model

    ctx = cli_context()
    store = ctx.store
    check = partial(check_restore, store, read_model(ctx))
    try:
        if _standing.uncovered_ids(store, [memory_id]):
            # Active, and held because its replacement was removed: nothing
            # to restore but its place in force (`handlers.uncovered`).
            with store.batch():
                memory, strip = store.load_one(memory_id), TrustStrip()
                check(memory)
                _standing.bring_back(store, [memory_id])
        else:
            # The same trust re-check the `memory_restore` MCP tool runs.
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
    # The same creation-side event the `memory_restore` MCP tool records:
    # the provenance derivation at `index.rebuild` reads a restore as this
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
    if json_out:
        payload: dict[str, Any] = {"id": memory.id, "scopes": memory.scopes}
        if strip.any:
            payload["trust_stripped"] = strip.to_dict()
        if held:
            payload["held"] = True
        sys.stdout.write(_json.dumps(payload, indent=2) + "\n")
        return
    sys.stdout.write(f"Restored {memory.id} [{','.join(memory.scopes)}]\n")
    if held:
        sys.stdout.write(
            "  held out of force until an agent reads it against the rules in "
            f'force: memory_update(id="{memory.id}", standing=<0 to 1>)\n'
        )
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

    from ..store_forget import has_residue, has_synced, leftover_ids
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
    cutoff = timedelta(days=days)

    store = ctx.store
    if has_synced(store.conn):
        _prune_everywhere(store, days, dry_run=dry_run, json_out=json_out)
        return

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
            sys.stdout.write(
                f"  {t.id} [removed={isoformat(t.removed)}]: {t.removed_reason}\n"
            )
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
        # It was paired since it was looked at above.
        sys.stderr.write(
            f"bettermemory tombstones prune: {exc}. Run it again to prune with "
            f"your other devices.\n"
        )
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


def _prune_everywhere(
    store: Store, days: int, *, dry_run: bool, json_out: bool
) -> None:
    """The prune of a store that syncs with the owner's other devices, or did
    (`store_forget.has_synced`): those forget the same (`native_program.prune`). A removal that one of them may
    not have heard of stays."""
    import json as _json

    from ..native_program import GaveUpError, prune
    from ..store_forget import is_paired, leftover_ids
    from ..store_schema import PairedStoreError

    try:
        done = prune(store, days, session=None, dry_run=dry_run)
    except GaveUpError as exc:
        sys.stderr.write(
            f"bettermemory tombstones prune: {exc}. What it pruned before stays "
            f"pruned. Run it again to prune the rest.\n"
        )
        raise SystemExit(1) from exc
    except (PairedStoreError, OSError, ValueError) as exc:
        sys.stderr.write(f"bettermemory tombstones prune: {exc}\n")
        raise SystemExit(1) from exc
    ids, unheard, beside = done["forgotten"], done["unheard"], done["beside"]
    waits_for = ", ".join(done["waits_for"])
    stopped = done["stopped"]
    left = leftover_ids(store.conn)
    if json_out:
        report = {
            "would_delete" if dry_run else "deleted": ids,
            "would_erase_from_log" if dry_run else "erased_from_log": [],
            "cutoff_days": days,
            "kept_unheard": unheard,
            "waits_for": done["waits_for"],
            "apart": done["apart"],
            "kept_beside_a_conflict": beside,
            "left_on_log": left,
            "freed_space_cleared": done["cleared"],
            "failed": done.get("failed"),
            "stopped": stopped,
        }
        sys.stdout.write(_json.dumps(report, indent=2) + "\n")
        if stopped:
            raise SystemExit(1)
        return
    if ids:
        did = "Would delete" if dry_run else "Deleted"
        there = ", on your other devices too" if is_paired(store.conn) else ""
        sys.stdout.write(
            f"{did} {len(ids)} tombstone(s) older than {days} days{there}:\n"
        )
        for memory_id in ids:
            sys.stdout.write(f"  {memory_id}\n")
    elif not unheard and not beside:
        sys.stdout.write(f"No tombstones older than {days} days.\n")
    if unheard:
        sys.stdout.write(
            f"Kept {len(unheard)} until every device has heard of the removal "
            f"from this one: {waits_for}. Sync with each of them from here, or "
            f"prune on a device that syncs with all of them.\n"
        )
        for name in done["apart"]:
            sys.stdout.write(
                f"The last sync with {name} left the two apart, and until one does "
                f"not, nothing removed since counts as heard there. A sync with it "
                f"says which memories it could not bring over, and why.\n"
            )
    if beside:
        sys.stdout.write(
            f"Kept {len(beside)}, since forgetting them also takes the other "
            f"side of a conflict between your devices.\n"
        )
    if left:
        sys.stdout.write(
            f"The log still holds the text of {len(left)} memories that an earlier "
            f"version pruned. Another device may hold them still, so they go only "
            f"where you name them: bettermemory sync forget {' '.join(left[:3])}"
            f"{' ...' if len(left) > 3 else ''}\n"
        )
    if done.get("failed"):
        sys.stdout.write(
            f"The store's file could not be cleared of what was deleted "
            f"({done['failed']}), so some of it is still there. The next forget "
            f"or sync tries again.\n"
        )
    elif not done["cleared"]:
        sys.stdout.write(
            "Another program is reading the store, so some of what was deleted "
            "is still in its files. The next forget or sync clears it.\n"
        )
    if stopped:
        sys.stderr.write(
            f"bettermemory tombstones prune: stopped part way ({stopped}). Run it "
            f"again to prune the rest.\n"
        )
        raise SystemExit(1)
