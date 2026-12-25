"""`bettermemory backup create|verify|restore`: verified bundles of the
bettermemory 9 store (`bettermemory.backup` holds the mechanism and says
why each step is where it is).

`create` copies the live store through SQLite's online backup API, which is
safe while the daemon serves, into an owner-only bundle with its head
checkpoint and a signed manifest. `verify` checks a bundle on a temporary
copy and never opens its files in place. `restore` puts a bundle back over
the store this CLI resolves, with the daemon stopped, moving the current
files aside and rewinding the head checkpoint on the record, so the
restored store reads ``ok`` under `bettermemory log verify` instead of
``tampered`` for good.

None of the three opens the live store through `cli_context`, which creates
stores and rekeys: `create` reads it through a read-only SQLite connection,
`verify` never touches it, and `restore` opens it only after the swap, with
``allow_rekey=False``, to verify it.
"""

from __future__ import annotations

import argparse
import json
import shlex
import sys
from pathlib import Path
from typing import Any


def add_subparser(
    sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> argparse.ArgumentParser:
    """Register ``backup`` and its ``create``, ``verify`` and ``restore``."""
    help_text = (
        "Verified backups of the bettermemory 9 store. `backup create` writes "
        "a consistent snapshot bundle while the daemon runs, `backup verify` "
        "checks a bundle's files, signature and log on a temporary copy, and "
        "`backup restore` puts one back with the daemon stopped, rewinding "
        "the head checkpoint on the record so `log verify` passes."
    )
    parser = sub.add_parser("backup", help=help_text, description=help_text)
    backup_sub = parser.add_subparsers(dest="backup_cmd")

    text = (
        "Write a bundle of the store: memory.sqlite (an online snapshot, "
        "safe while the daemon writes), the head checkpoint at the snapshot "
        "and a manifest signed with the store's key (version, store id, key "
        "fingerprints, head seq and MAC, row counts, a SHA-256 of every "
        "file). The bundle directory is 0700 and its files 0600. Without "
        "--include-key the keys stay out of the bundle and the manifest "
        "names the fingerprint they must match: keep a copy of the keys "
        "directory somewhere apart from the bundles. Exit 0 when the bundle "
        "is written, 1 when it could not be (--include-key with no key "
        "held, a write error, a store that is itself inside a backup bundle, "
        "refused before anything is written), 2 when there is no store."
    )
    create = backup_sub.add_parser("create", help=text, description=text)
    create.add_argument(
        "--out",
        type=str,
        default=None,
        metavar="DIR",
        help=(
            "Write the bundle under DIR, as DIR/<UTC timestamp>/. DIR is "
            "created owner-only when missing and left as it is when it "
            "exists. Default: the backups directory beside the store file."
        ),
    )
    create.add_argument(
        "--include-key",
        action="store_true",
        help=(
            "Copy the store's keys into the bundle (0600), so it can be "
            "checked and restored on a machine without them (there it reads "
            "unverifiable, self-signed, and restores with --trust-bundle-key). "
            "Anyone holding such a bundle can sign rows as this store."
        ),
    )
    create.add_argument(
        "--json", action="store_true", help="Emit the result as JSON instead of text."
    )

    text = (
        "Check a bundle: every file's size and SHA-256 against the manifest, "
        "the manifest's signature, then the log (MACs, chain, segments, the "
        "head and the fold) on a temporary copy; the bundle itself is never "
        "opened in place. Keys come from the keys directory, else from the "
        "bundle when it carries them; a signature counts only under a key "
        "the keys directory holds, since anyone who can write a bundle can "
        "sign it with a key they put in it. Exit 0 when the bundle verifies, "
        "1 when it is tampered or does not match its manifest, 2 when it "
        "cannot be verified (a key is held nowhere, the manifest is unsigned "
        "or signed only by a key the bundle carries) or on a usage error."
    )
    verify = backup_sub.add_parser("verify", help=text, description=text)
    verify.add_argument("bundle", metavar="BUNDLE", help="The bundle directory.")
    verify.add_argument(
        "--keys-dir",
        type=str,
        default=None,
        metavar="DIR",
        help=(
            "Read keys the bundle does not carry from DIR instead of the "
            "store's keys directory (BETTERMEMORY_KEYS_DIR or the default)."
        ),
    )
    verify.add_argument(
        "--key-file",
        action="append",
        default=[],
        metavar="FILE",
        help=(
            "Check the bundle under the keys in FILE too (what `key export` "
            "wrote, or a .key file), kept apart from the bundle. May be given "
            "more than once."
        ),
    )
    verify.add_argument(
        "--json", action="store_true", help="Emit the report as JSON instead of text."
    )

    text = (
        "Restore a bundle over the store this command resolves. Refuses "
        "while a daemon holds the store (close every session, run "
        "`bettermemory down`), refuses a store that is itself inside a "
        "backup bundle, and refuses a bundle that does not verify, "
        "including one signed only by a key it carries unless "
        "--trust-bundle-key. "
        "Moves the current store file and its -wal and -shm aside as "
        "<store>.pre-restore-<UTC timestamp> (never deleted), copies the "
        "bundle's database in, installs any key it needs from the bundle, "
        "rewinds the head checkpoint to the bundle's and records the rewind "
        "in <store_id>.backup_restore.json beside it, then runs log verify "
        "on the restored store. Without --yes prints the plan and changes "
        "nothing. Old rows whose key is held nowhere (the store once lost its "
        "key) don't stop a restore: it names them, and log verify then reads "
        "unverifiable. Exit 0 when restored, 1 when refused "
        "or failed, 2 on a usage error, 3 when --yes was not given."
    )
    restore = backup_sub.add_parser("restore", help=text, description=text)
    restore.add_argument("bundle", metavar="BUNDLE", help="The bundle directory.")
    restore.add_argument(
        "--yes", action="store_true", help="Carry out the restore; without it, plan."
    )
    restore.add_argument(
        "--trust-bundle-key",
        action="store_true",
        help=(
            "Restore a bundle whose manifest is signed only by a key it "
            "carries (an --include-key bundle on a machine whose keys "
            "directory does not hold that key). The bundle's key becomes the "
            "store's current key, retiring any other, so use it only for a "
            "bundle kept where no one else can write. A bundle whose log "
            "goes on from a key the keys directory holds under a key only "
            "the bundle carries reads tampered and is refused even so."
        ),
    )
    restore.add_argument(
        "--move-store",
        action="store_true",
        help=(
            "Restore into this directory though the store the bundle was made "
            "of is still in use in another one. The keys go with the restored "
            "store, and the other opens for reading only from then on; without "
            "this such a restore is refused."
        ),
    )
    restore.add_argument(
        "--key-file",
        action="append",
        default=[],
        metavar="FILE",
        help=(
            "Take the store's keys from FILE (what `key export` wrote, or a "
            ".key file), kept apart from the bundle: on a new machine, where "
            "`key import` has no store to file them for yet. A key in it counts "
            "as one the keys directory holds, and the ones the bundle's log "
            "names are filed there. May be given more than once."
        ),
    )
    restore.add_argument(
        "--json", action="store_true", help="Emit the result as JSON instead of text."
    )

    text = (
        "Remove the record a restore that did not finish left beside the "
        "store (<store>.restore-lock): while it is there, every writing open "
        "of the store is refused, since the store may be part restored. "
        "Running the restore again finishes it instead. A store that restore "
        "had moved aside, with nothing in its place yet, is put back first. "
        "Without --yes prints the record and changes nothing. "
        "Exit 0 when there is nothing to clear or it was cleared, 1 while a "
        "restore holds the lock or a command reads or opens the store, or when "
        "no store is there and the record does not say where it went, 2 on a "
        "usage error, 3 when --yes was not given."
    )
    unlock = backup_sub.add_parser("unlock", help=text, description=text)
    unlock.add_argument(
        "--yes", action="store_true", help="Clear the lock; without it, show it."
    )
    unlock.add_argument(
        "--json", action="store_true", help="Emit the result as JSON instead of text."
    )
    return parser


def run(args: argparse.Namespace, *, sub_parser: argparse.ArgumentParser) -> None:
    """Dispatch handler for ``bettermemory backup ...``."""
    command = args.backup_cmd
    if command is None:
        sub_parser.print_help()
        raise SystemExit(2)
    if command == "create":
        _create(args, parser=sub_parser)
    elif command == "verify":
        _verify(args, parser=sub_parser)
    elif command == "restore":
        _restore(args, parser=sub_parser)
    elif command == "unlock":
        _unlock(args, parser=sub_parser)
    else:
        sub_parser.error(f"unknown backup command: {command!r}")


def _store_file(parser: argparse.ArgumentParser) -> Path:
    """The store this CLI resolves, from the config read without its
    first-run write (a plan changes nothing, a default config.toml
    included); a config that does not load exits 2 with its message."""
    from ._common import read_only_store_path

    return read_only_store_path(parser)


def _bundle_dir(value: str, parser: argparse.ArgumentParser) -> Path:
    bundle = Path(value).expanduser()
    if not bundle.is_dir():
        parser.error(f"no bundle directory at {bundle}")
    return bundle


def _key_files(args: argparse.Namespace) -> list[Path]:
    return [Path(name).expanduser() for name in args.key_file]


def _emit_json(document: dict[str, Any]) -> None:
    sys.stdout.write(json.dumps(document, indent=2, sort_keys=True) + "\n")


def _text(lines: list[str]) -> str:
    """`lines` as the text a report prints. They quote what a bundle and a
    store file say about themselves (a manifest's creation time, the
    fingerprints a rekey row names, the store id in meta), which anyone
    able to write those files chose: each line goes through
    `history.printable`, so an escape sequence in them stays text."""
    from ..history import printable

    return "\n".join(printable(line) for line in lines) + "\n"


def _unchecked_lines(unchecked: list[dict[str, Any]]) -> list[str]:
    """What cannot be checked of rows whose key is held nowhere, in the
    words `create`, `verify` and `restore` share."""
    return [
        f"  seq {run['first_seq']} to {run['last_seq']}: signed with the key "
        f"{str(run['key_fingerprint'])[:16]}, which is not held here, so nothing "
        "can show who wrote these rows. The bundle's signature shows only that "
        "they are as the store held them when it was backed up. A restore takes "
        "them, and `log verify` then reads the store unverifiable, as it did "
        "before"
        for run in unchecked
    ]


# ---------------------------------------------------------------------------
# create
# ---------------------------------------------------------------------------


def _create(args: argparse.Namespace, *, parser: argparse.ArgumentParser) -> None:
    from ..backup import BackupError, create_backup

    store_file = _store_file(parser)
    if not store_file.is_file():
        parser.error(f"no bettermemory 9 store at {store_file}")
    out = Path(args.out).expanduser() if args.out else None
    try:
        result = create_backup(store_file, out_dir=out, include_key=args.include_key)
    except BackupError as exc:
        # The error and the warnings quote fingerprints read from the
        # store's meta and its rekey rows, which an editor of the file
        # chose: printed as text, like the report.
        sys.stderr.write(_text([f"bettermemory backup create: {exc}"]))
        raise SystemExit(1) from None
    for warning in result["warnings"]:
        sys.stderr.write(_text([f"bettermemory backup create: warning: {warning}"]))
    if args.json:
        _emit_json(result)
    else:
        sys.stdout.write(render_create(result))
    raise SystemExit(0)


def render_create(result: dict[str, Any]) -> str:
    """The text form of a `create_backup` result."""
    manifest = result["manifest"]
    counts = manifest["counts"]
    fingerprint = str(manifest["key_fingerprint"])
    lines = [
        f"bettermemory backup create: wrote {result['bundle']}",
        f"  store {manifest['source']}",
        f"  id {manifest['store_id']}",
        f"  head seq {manifest['head']['seq']}, {counts.get('log', 0)} log rows, "
        f"{counts.get('memories', 0)} memories, "
        f"{counts.get('tombstones', 0)} tombstones, "
        f"{counts.get('episodes', 0)} episodes",
    ]
    if manifest["key_included"]:
        lines.append(
            f"  key {fingerprint[:16]} INCLUDED: anyone holding this bundle can "
            "sign rows as this store; keep it where only you can read it"
        )
    else:
        lines.append(
            f"  key {fingerprint[:16]} not included: verifying or restoring "
            "needs it from the keys directory; back that up apart from the "
            "bundles (`bettermemory key export --out FILE`, given back with "
            "`backup restore BUNDLE --key-file FILE`)"
        )
    if "mac" not in manifest:
        lines.append(
            "  manifest NOT signed: the store's key is not held here, and `backup "
            "restore` refuses the bundle"
        )
    else:
        lines.extend(_unchecked_lines(result["unchecked"]))
    lines.append(
        "  check it with: bettermemory backup verify "
        f"{shlex.quote(str(result['bundle']))}"
    )
    return _text(lines)


# ---------------------------------------------------------------------------
# verify
# ---------------------------------------------------------------------------


def _verify(args: argparse.Namespace, *, parser: argparse.ArgumentParser) -> None:
    from ..backup import VERIFY_EXIT, BackupError, verify_bundle

    bundle = _bundle_dir(args.bundle, parser)
    keys_dir = Path(args.keys_dir).expanduser() if args.keys_dir else None
    try:
        report = verify_bundle(bundle, keys_dir=keys_dir, key_files=_key_files(args))
    except BackupError as exc:
        parser.error(str(exc))
    if args.json:
        _emit_json(report)
    else:
        sys.stdout.write(render_verify(report))
    raise SystemExit(VERIFY_EXIT[report["status"]])


def _problem_line(problem: dict[str, Any]) -> str:
    extra = {k: v for k, v in problem.items() if k != "problem"}
    if "seq" in extra:
        return f"seq {extra['seq']} ({extra.get('kind', '')}): {problem['problem']}"
    if not extra:
        return str(problem["problem"])
    detail = ", ".join(f"{k} {v}" for k, v in sorted(extra.items()))
    return f"{problem['problem']}: {detail}"


def render_verify(report: dict[str, Any], *, title: str = "backup verify") -> str:
    """The text form of a `verify_bundle` report."""
    lines = [
        f"bettermemory {title}: {report['status']}",
        f"  bundle {report['bundle']}",
    ]
    if report["store_id"] is not None:
        head = report["head"] or {}
        lines.append(
            f"  store {report['store_id']}, created {report['created_at']}, "
            f"head seq {head.get('seq')}"
        )
    if report["files"]:
        lines.append(
            "  files "
            + ", ".join(f"{f['name']} {f['status']}" for f in report["files"])
        )
    if report["manifest_mac"] == "self_signed":
        lines.append(
            "  manifest signature self_signed: made with a key only the bundle "
            "carries, which proves the bundle whole but not who made it"
        )
    elif report["manifest_mac"] is not None:
        lines.append(f"  manifest signature {report['manifest_mac']}")
    for key in report["keys"]:
        source = key["source"] or "held nowhere"
        where = {
            "bundle": "from the bundle",
            "keys_dir": "from the keys directory",
            "key_file": "from the key file",
        }
        lines.append(f"  key {key['fingerprint'][:16]} {where.get(source, source)}")
    log = report["log"]
    if log is not None:
        lines.append(
            f"  log {log['status']}: {log['rows']} rows in "
            f"{len(log['segments'])} segment(s), head {log['head']['status']}, "
            f"fold {log['fold']['status']}"
        )
        lines.extend(_unchecked_lines(report["unchecked"] or []))
    problems = list(report["problems"])
    if log is not None:
        problems += list(log["problems"])
        unaccounted = log.get("unaccounted_ids") or []
        problems += [{"problem": "unaccounted", "id": rid} for rid in unaccounted]
    if problems:
        lines.append("  problems")
        lines.extend(f"    {_problem_line(p)}" for p in problems)
    return _text(lines)


# ---------------------------------------------------------------------------
# restore
# ---------------------------------------------------------------------------


def _restore(args: argparse.Namespace, *, parser: argparse.ArgumentParser) -> None:
    from ..backup import RESTORE_EXIT, restore_bundle

    bundle = _bundle_dir(args.bundle, parser)
    report = restore_bundle(
        bundle,
        _store_file(parser),
        apply=args.yes,
        trust_bundle_key=args.trust_bundle_key,
        key_files=_key_files(args),
        move_store=args.move_store,
    )
    if args.json:
        _emit_json(report)
    else:
        sys.stdout.write(render_restore(report))
    raise SystemExit(RESTORE_EXIT[report["status"]])


def _head_text(head: dict[str, Any] | None) -> str:
    return "none" if head is None else f"seq {head['seq']}"


def _origin_text(origin: dict[str, Any] | None) -> str:
    """An origin anchor as the report carries it (`HistoryOrigin.to_dict`):
    its seq, and enough of its MAC, and of its key's fingerprint when it
    names one, to tell two anchors apart."""
    if origin is None:
        return "none"
    said = f"seq {origin['seq']}, mac {str(origin['mac'])[:16]}"
    key = origin.get("key_fingerprint")
    return said + (f", key {str(key)[:16]}" if key else "")


def _change_text(before: str, after: str) -> str:
    return f"{before}, unchanged" if before == after else f"{before} -> {after}"


def _anchor_lines(
    report: dict[str, Any], plan: dict[str, Any], *, done: bool
) -> list[str]:
    """The origin anchor, the key ring's binding and the replaced log's end,
    before and after: what `--json` and the restore record carry. A
    restore that stopped before it installed the anchor or bound the ring
    says the one it left."""
    lines: list[str] = []
    origin = report["origin"] if done else plan["origin"]
    if origin is None:
        lines.append(
            f"  origin anchor: {_origin_text(plan['origin']['before'])}, not changed"
        )
    else:
        lines.append(
            "  origin anchor: "
            + _change_text(
                _origin_text(origin["before"]), _origin_text(origin["after"])
            )
        )
    binding = report["binding"] if done else plan["binding"]
    if binding is None:
        lines.append(
            f"  key ring bound to: {plan['binding']['before'] or 'no file'}, not changed"
        )
    else:
        lines.append(
            "  key ring bound to: "
            + _change_text(binding["before"] or "no file", str(binding["after"]))
        )
    end = plan.get("log_end_before")
    if end is not None:
        lines.append(
            f"  the log it replaces ended at seq {end['seq']} (read from {end['path']})"
        )
    elif plan["head"]["before"] is None:
        lines.append(
            "  the log it replaces: no copy of the store on this host says where "
            "it ended, so `log export` warns every cursor past the restored head"
        )
    return lines


def render_restore(report: dict[str, Any]) -> str:
    """The text form of a `restore_bundle` report."""
    status = report["status"]
    heading = {
        "planned": "plan (nothing changed; run again with --yes to restore)",
    }.get(status, status)
    lines = [
        f"bettermemory backup restore: {heading}",
        f"  bundle {report['bundle']}",
        f"  store {report['store']}",
    ]
    if report["detail"]:
        lines.append(f"  {report['detail']}")
    verification = report["verify"]
    if verification is not None and verification["status"] != "ok":
        # Line by line, so `_text` sees each one and no line break.
        first, *rest = render_verify(verification).splitlines()
        lines.append(first)
        lines.extend("  " + line for line in rest)
    plan = report["plan"]
    if plan is not None:
        current = plan["current_store_id"]
        if current is None:
            lines.append("  current store: none readable at the path")
        elif current == plan["bundle_store_id"]:
            lines.append(f"  current store {current}, the bundle's own")
        else:
            lines.append(
                f"  current store {current}; the bundle is a different store, "
                f"{plan['bundle_store_id']}"
            )
        if report.get("displaced") is not None:
            lines.append(
                f"  the store at {report['displaced']} is still there: "
                + (
                    "it opens for reading only now, and every session that uses "
                    "it no longer saves"
                    if status == "restored"
                    else "it opens for reading only once this restore is done, so "
                    "the restore waits for --move-store beside --yes"
                    if status == "planned"
                    else "a finished restore leaves it open for reading only"
                )
            )
        if plan.get("trusted_bundle_key"):
            lines.append(
                f"  trusting the bundle's own key {plan['trusted_bundle_key'][:16]} "
                "(--trust-bundle-key)"
            )
        if plan.get("unfinished_restore") is not None:
            from ..restore_lock import describe

            lines.append(
                "  a restore of this store did not finish, or is running "
                f"({describe(plan['unfinished_restore'])}); this one takes it over"
            )
        # A plan says what would happen; a restore that ran, finished or
        # not, says what did, so a failure part way never reads as a key
        # installed or a head rewound that was not.
        done = status != "planned"
        moves = report["moved_aside"] if done else plan["move_aside"]
        verb = "moved aside" if done else "move aside"
        for move in moves:
            lines.append(f"  {verb}: {move['from']} -> {move['to']}")
        if plan.get("linked_to") is not None and moves:
            lines.append(
                f"  {report['store']} {'was' if done else 'is'} a symbolic link to "
                f"{plan['linked_to']}: the restored store "
                f"{'is' if done else 'will be'} a file in the link's place, and the "
                "store before it stays there"
            )
        lines.extend(_aside_lines(report.get("earlier_aside")))
        for action in report["keys_installed"] if done else plan["keys"]:
            what = (
                "current key" if action["action"] == "make_current" else "retired key"
            )
            retires = (
                f", retiring {action['retires'][:16]}" if action["retires"] else ""
            )
            lines.append(
                f"  key {action['fingerprint'][:16]}: "
                f"{'installed' if done else 'install'} as the {what} from "
                f"the {action['source'].replace('_', ' ')}{retires}"
            )
        if done and report["head"] is None:
            lines.append(
                f"  head checkpoint: {_head_text(plan['head']['before'])}, not rewound"
            )
        else:
            head = report["head"] or plan["head"]
            record = report["record"] if done else plan["record"]
            lines.append(
                f"  head checkpoint: {_head_text(head['before'])} -> "
                f"{_head_text(head['after'])}, "
                + (f"recorded in {record}" if record else "the rewind not recorded")
            )
        lines.extend(_anchor_lines(report, plan, done=done))
    row = report.get("row")
    if row is not None:
        lines.append(f"  store_restored row appended at seq {row['seq']}")
    elif status == "restored":
        lines.append(
            "  no store_restored row yet: this build opens the restored store for "
            "reading only (a schema step waits on it) in every open but the "
            "owner's, which runs the step and appends the row; the restore "
            "record keeps the entry meanwhile. Only a bettermemory without the "
            "step writes to the store before that open: one from 9.0.0rc18 on "
            "appends the row at its own owner open, and a record written first, "
            "by a build before 9.0.0rc18 or by an open that is not the owner's, "
            "withholds the row, as the next owner open says, the record keeping "
            "the restore (row_withheld)"
        )
    log = report["log"]
    if log is not None:
        lines.append(
            f"  log verify of the restored store: {log['status']}"
            + (
                ", as the bundle read, for the rows no key here can check"
                if status == "restored" and log["status"] != "ok"
                else ""
            )
        )
    return _text(lines)


# ---------------------------------------------------------------------------
# unlock
# ---------------------------------------------------------------------------


def _unlock(args: argparse.Namespace, *, parser: argparse.ArgumentParser) -> None:
    from ..restore_aside import UNLOCK_REFUSED, unlock
    from ..restore_lock import UNLOCK_EXIT

    try:
        report = unlock(_store_file(parser), apply=args.yes)
    except OSError as exc:
        sys.stderr.write(_text([f"bettermemory backup unlock: {exc}"]))
        raise SystemExit(1) from None
    if args.json:
        _emit_json(report)
    else:
        sys.stdout.write(render_unlock(report))
    raise SystemExit({**UNLOCK_EXIT, UNLOCK_REFUSED: 1}[report["status"]])


def render_unlock(report: dict[str, Any]) -> str:
    """The text form of a `restore_aside.unlock` report."""
    from ..restore_lock import HOLDER_READER, describe

    lock = report["lock"]
    marker = report["marker"]
    record = "" if marker is None else f" ({describe(marker)})"
    if report.get("holder") == HOLDER_READER:
        # The marker is the restore that did not finish; what holds the
        # lock now is a command reading or opening the store.
        held = (
            f"a command is reading or opening the store, and holds {lock} until "
            f"it has finished; run this again then. The lock records a restore "
            f"that did not finish{record}"
            if marker is not None
            else f"a command is reading or opening the store, and holds {lock} "
            "until it has finished; run this again then"
        )
    else:
        held = (
            f"a restore holds {lock} now{record}; let it finish, or run this "
            "again once it has stopped"
        )
    back = [m for m in report.get("put_back") or [] if not m["to"].endswith("-shm")]
    if back:
        # The store file's own move is the last of those made.
        planned = (
            f"to put the store back ({back[-1]['from']}, where that restore had "
            "moved it before it stopped)"
        )
        cleared = (
            f"the store is back from {back[-1]['from']}, where that restore had "
            "moved it, and opens as it was before"
        )
    else:
        planned = "to clear it and open the store as it stands"
        cleared = "the store opens as it stands"
    line = {
        "clear": f"nothing to clear: {lock} records no restore",
        "held": held,
        "planned": (
            f"{lock} records a restore that did not finish{record}; run again "
            f"with --yes {planned}, or run that restore again to finish it"
        ),
        "cleared": f"cleared {lock}, a restore that did not finish{record}; {cleared}",
        "refused": f"refused, nothing changed: {report.get('detail')}",
    }[report["status"]]
    return _text(
        [f"bettermemory backup unlock: {line}", *_aside_lines(report.get("aside"))]
    )


def _aside_lines(aside: list[str] | None) -> list[str]:
    """Where an unfinished restore's report says the user's own store is."""
    if not aside:
        return []
    return [
        "  the store as it was before that restore is kept at "
        f"{aside[0]}"
        + (f" (and, from a later try, {', '.join(aside[1:])})" * (len(aside) > 1))
    ]
