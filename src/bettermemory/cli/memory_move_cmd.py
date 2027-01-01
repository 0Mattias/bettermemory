"""`bettermemory memory move <record id> --project <id>`: a declaration
(design 2.1, 8.8) that re-homes one record to another project, or to
``global``. Like `bettermemory project join`, it prints what it is about
to do and runs `Membership.declare` with the OS user as the principal,
from any stdin. Then it says what the move does not do by itself
(`_who_sees_it`, `_left_behind`): who is shown the memory from here on, and
which older memory counts again in the project it left.

`bettermemory memory history <record id>` reads instead of declaring:
every log row that made, changed, verified, removed or restored the
record, in log order, with each row's actor and whether its MAC checks
(`bettermemory.history`). It opens the store read-only, as `log verify`
does, so reading a history never creates, migrates or rekeys a store.

`bettermemory memory verify <record id>` says a memory still holds
(`_curate.verify`): alone, what the memory_update tool's ``verified=True``
does; with evidence named, that evidence and no other.
"""

from __future__ import annotations

import argparse
import sys
from typing import TYPE_CHECKING

from ._common import typed_id

if TYPE_CHECKING:
    from ..membership import Home, Membership
    from ..store import Store


def add_subparser(
    sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> argparse.ArgumentParser:
    """Register ``memory`` and its ``move``, ``history`` and ``verify`` commands."""
    help_text = (
        "One record at a time. `memory move` re-homes a record to another "
        "project (or global); `memory history` lists every log row that "
        "made, changed or removed it; `memory verify` says it still holds."
    )
    parser = sub.add_parser("memory", help=help_text, description=help_text)
    memory_sub = parser.add_subparsers(dest="memory_cmd")
    text = (
        "Move one memory or episode to project ID (or `global`): its home "
        "names that project from here on, with a log row naming you."
    )
    move = memory_sub.add_parser("move", help=text, description=text)
    move.add_argument(
        "record", type=typed_id, metavar="RECORD_ID", help="A memory or episode id."
    )
    move.add_argument(
        "--project",
        required=True,
        metavar="ID",
        help="The project id (P001) or its name, or `global`.",
    )
    history_text = (
        "Every log row that made, changed, verified, removed or restored one "
        "memory or episode, in log order: seq, time, kind, what the row did, "
        "the actor of the tool call (or the record's author on a put row) and "
        "whether the row's MAC checks under this host's key. Links and "
        "conflicts from other records that name it are listed as references. "
        "Read-only. Exit 0 when the history reads clean, 1 when a row fails "
        "its MAC or the live record has no log row that put it as it stands, "
        "2 when no store or no record by that id is found, or the config or "
        "the store file cannot be read."
    )
    history = memory_sub.add_parser(
        "history", help=history_text, description=history_text
    )
    history.add_argument(
        "record", type=typed_id, metavar="RECORD_ID", help="A memory or episode id."
    )
    history.add_argument(
        "--diff",
        action="store_true",
        help=(
            "Add a unified diff of the body under every version that changed "
            "it, the first version against nothing. Bodies are printed as "
            "stored."
        ),
    )
    history.add_argument(
        "--json",
        action="store_true",
        help="Emit the history as JSON (format bettermemory-history, version 1).",
    )
    _add_verify(memory_sub)
    return parser


def _add_verify(
    memory_sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> None:
    text = (
        "Say that one memory still holds. Alone, each path it names is recorded "
        "as it is found, present or absent; a declared claim that the code "
        "contradicts refuses. With evidence named, that evidence is recorded and "
        "no other, each list replacing the memory's own."
    )
    verify = memory_sub.add_parser("verify", help=text, description=text)
    verify.add_argument(
        "record", type=typed_id, metavar="RECORD_ID", help="A memory id."
    )
    for flag, metavar, said in (
        ("--path", "PATH", "A path you checked, which exists."),
        ("--absent", "PATH", "A path that is missing on purpose."),
        ("--commit", "SHA", "A commit you checked."),
        ("--version", "TEXT", "A version you checked."),
        (
            "--claim",
            "CLAIM",
            "What the memory says of the code: path, path::symbol, "
            "path::NAME=literal, or !path for absent. Checked now, watched after.",
        ),
    ):
        verify.add_argument(
            flag, action="append", metavar=metavar, help=f"{said} Repeatable."
        )
    verify.add_argument("--note", metavar="TEXT", help="What you checked, in words.")
    verify.add_argument(
        "--path-mode",
        choices=["auto", "literal", "reference"],
        default="auto",
        help="Read paths as typed (literal) or as references in code "
        "(reference). Default: auto.",
    )
    verify.add_argument("--json", action="store_true", help="Emit JSON.")


def run(args: argparse.Namespace, *, sub_parser: argparse.ArgumentParser) -> None:
    """Dispatch handler for ``bettermemory memory ...``."""
    if args.memory_cmd is None:
        sub_parser.print_help()
        raise SystemExit(2)
    if args.memory_cmd == "move":
        _move(args.record, args.project)
        return
    if args.memory_cmd == "history":
        _history(args.record, diff=args.diff, json_out=args.json, parser=sub_parser)
        return
    if args.memory_cmd == "verify":
        from ._curate import verify

        verify(
            args.record,
            paths=args.path,
            absent=args.absent,
            commits=args.commit,
            versions=args.version,
            claims=args.claim,
            note=args.note,
            path_mode=args.path_mode,
            json_out=args.json,
        )
        return
    sub_parser.error(f"unknown memory command: {args.memory_cmd!r}")


def _move(record_id: str, project_id: str) -> None:
    from ..membership import GLOBAL, Declaration
    from ..handlers.rules_broken import command_lines, rules_broken
    from ..handlers.slots import check_move, declare
    from .project_cmd import (
        context,
        named,
        open_model,
        principal,
        project_or_refuse,
        refuse,
    )

    ctx = context()
    model = open_model(ctx)
    home = model.home(record_id)
    if home is None:
        refuse(f"{record_id} has no home recorded; nothing changed")
    target = GLOBAL if project_id == GLOBAL else project_or_refuse(model, project_id)
    stays = target == home.project
    if stays and _own(model, home):
        print(f"bettermemory: {record_id} is already in {named(model, target)}")
        return
    try:
        check_move(ctx.store, model, record_id, target)
    except ValueError as exc:
        refuse(str(exc))
    written = f" (written in checkout {home.checkout})" if home.checkout else ""
    if stays:
        print(
            f"bettermemory memory move: {home.kind} {record_id}{written} came to "
            f"{named(model, target)} with a merge, and now stays there when the "
            "merge is undone"
        )
    else:
        print(
            f"bettermemory memory move: {home.kind} {record_id}{written} leaves "
            f"{named(model, home.project)} for {named(model, target)}"
        )
    done, values = declare(
        ctx.store,
        model,
        Declaration("move", principal(), record=record_id, target=target),
    )
    print(f"bettermemory: {record_id} is in {named(model, done.project)}")
    if values:
        print(f"  {values}")
    if not ctx.store.has_memory(record_id):
        return
    if target == GLOBAL:
        print(f"  {_who_sees_it(ctx.store, record_id)}")
    for line in _left_behind(ctx.store, model, record_id, home):
        print(f"  {line}")
    memory = ctx.store.load_one(record_id)
    for line in command_lines(rules_broken(ctx.store, ctx.config, model, memory)):
        print(f"  {line}")


def _own(model: Membership, home: Home) -> bool:
    """Whether the memory of `home` is in its project whatever merge is
    undone: put there by name, or written there and in one of its checkouts."""
    if home.project != home.recorded_project:
        return False
    if home.checkout is None or home.rule.endswith(":move"):
        return True
    side = next((k.project for k in model.checkouts() if k.id == home.checkout), None)
    return side is None or side == home.project or model.canonical(side) != home.project


def _who_sees_it(store: Store, record_id: str) -> str:
    """Which sessions are shown a memory that belongs to no project now: a
    `projects:` scope keeps it to the projects it names, and only a rule is
    in a session's opening (`rules.RuleView`)."""
    from ..admission import EVERY_RECORD
    from ..membership import PROJECT_SCOPE
    from ..rules import rule_ids

    scopes = store.load_one(record_id).scopes
    naming = list(dict.fromkeys(s for s in scopes if s.startswith(PROJECT_SCOPE)))
    if naming:
        rest = [s for s in scopes if s not in naming] or ["<another scope>"]
        listed = ", ".join(f'"{s}"' for s in rest)
        return (
            f"Not shown in every project: its scope {' and '.join(naming)} keeps it "
            "to that project, and elsewhere only a search finds it. To share it "
            "with every project, take the scope off: your agent does it with "
            f'memory_update(id="{record_id}", scopes=[{listed}]).'
        )
    if any(record_id in ids for ids in rule_ids(store, EVERY_RECORD)):
        return "A rule: every session in every project is shown it when it opens."
    return (
        "Not a rule, so no session is shown it when it opens; a search in any "
        "project finds it."
    )


def _left_behind(
    store: Store, model: Membership, record_id: str, was: Home
) -> list[str]:
    """A line for each older memory the moved one had replaced and, from
    where it is now, replaces no longer, unless another still does."""
    from ..admission import Admission, covers
    from ..control_tokens import defang_control_tokens
    from ..membership import SEARCH_AUTO_SCOPE
    from ..models import LinkType
    from ..recall_admission import summarize
    from ..store_returned import replaced_by
    from .project_cmd import named

    admission = Admission(SEARCH_AUTO_SCOPE, None, model)
    now = model.home(record_id)
    lines = []
    for link in store.load_one(record_id).links:
        older = link.target_id
        if link.type != LinkType.SUPERSEDES or not store.has_memory(older):
            continue
        its = model.home(older)
        if its is None or not covers(admission, was, its):
            continue
        if any(
            covers(admission, now if by == record_id else model.home(by), its)
            for by in replaced_by(store, older)
        ):
            continue
        text = defang_control_tokens(summarize(store.load_one(older).body))
        lines.append(
            f'{older} counts again in {named(model, its.project)}: "{text}" The '
            "memory you moved had replaced it there. If it is out of date, move it "
            f"too (`bettermemory memory move {older} --project ID`), or have your "
            f'agent forget it: memory_remove(id="{older}").'
        )
    return lines


def _history(
    record_id: str, *, diff: bool, json_out: bool, parser: argparse.ArgumentParser
) -> None:
    from ..history import record_history, render_json, render_text
    from ..models import is_valid_ulid
    from ._common import open_read_only, read_only_store_path

    # A record id is a ULID. Anything else is refused before the log is
    # scanned: the scan is a substring test, and a short or empty needle
    # would match rows that have nothing to do with any one record.
    if not is_valid_ulid(record_id):
        parser.error(f"{record_id!r} is not a record id (a 26-character ULID)")
    # The config without its first-run write. A read-only open: reading
    # a history must not write a rekey row, as `log verify` must not.
    # Without the key the rows are listed and their MACs reported as
    # unverifiable. A config or a store file that cannot be read exits 2,
    # never 1, which is a finding here.
    path = read_only_store_path(parser)
    store = open_read_only(parser, path)
    try:
        history = record_history(store, record_id)
    finally:
        store.close()
    if not history.known:
        sys.stderr.write(f"bettermemory: no record {record_id} in {path}\n")
        raise SystemExit(2)
    if json_out:
        sys.stdout.write(render_json(history, diff=diff))
    else:
        sys.stdout.write(render_text(history, diff=diff))
    raise SystemExit(history.exit_code)


__all__ = ["add_subparser", "run"]
