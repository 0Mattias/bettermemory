"""`bettermemory outside`: the memories that wait under the outside-input
label (`outside_input`), and the owner's confirmation of one.

`list` prints each record whose ``outside_input`` row has no
confirmation after it, with the outside tools its session called.
`confirm ID` writes the ``outside_confirmed`` row, after which the
session brief, prompt recall and the rule check read the record as any
other. Confirming is a terminal act: it refuses unless stdin and stdout
are both a terminal, prints the body, and confirms only when the id is
typed back, so the session that wrote the memory cannot confirm it in
passing. The value of a ``key:`` slot stood beside the one from before,
which it then replaces. An agent with a pseudo-terminal can still drive it; that is
defense in depth, not a boundary (SECURITY.md).
"""

from __future__ import annotations

import argparse
import json
import sys
from typing import Any, TextIO

from .._printable import printable
from ._common import cli_context, cli_recorder, read_only_context, typed_id

HELP = (
    "Review the memories written in a session that read outside content "
    "(a web page, a search, another server's MCP tool). They stay stored and "
    "searchable, but the session brief and prompt recall leave them out and "
    "the rule check quotes only the rule lines you typed, until you confirm "
    "one here. Subcommands: list, confirm."
)


def add_subparser(
    sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> argparse.ArgumentParser:
    """Register the ``outside`` group and its two subcommands."""
    parser = sub.add_parser("outside", help=HELP, description=HELP)
    outside_sub = parser.add_subparsers(dest="outside_cmd")
    list_help = "Print the memories still waiting for your confirmation."
    listing = outside_sub.add_parser("list", help=list_help, description=list_help)
    listing.add_argument(
        "--json", action="store_true", help="Emit JSON instead of text."
    )
    confirm_help = (
        "Confirm one waiting memory, so it is delivered like any other. "
        "Needs a terminal on stdin and stdout and asks you to type the id "
        "back."
    )
    confirming = outside_sub.add_parser(
        "confirm", help=confirm_help, description=confirm_help
    )
    confirming.add_argument("id", type=typed_id, metavar="ID", help="The memory's id.")
    return parser


def run(args: argparse.Namespace, *, sub_parser: argparse.ArgumentParser) -> None:
    """Dispatch ``bettermemory outside``."""
    if args.outside_cmd == "list":
        _list(json_out=args.json, parser=sub_parser)
        return
    if args.outside_cmd == "confirm":
        code = confirm(args.id, stdin=sys.stdin, stdout=sys.stdout)
        if code:
            raise SystemExit(code)
        return
    sub_parser.print_help()
    raise SystemExit(2)


def _first_line(body: str, limit: int = 100) -> str:
    line = body.strip().splitlines()[0] if body.strip() else ""
    return line if len(line) <= limit else line[: limit - 1] + "…"


def _list(*, json_out: bool, parser: argparse.ArgumentParser) -> None:
    from ..outside_input import pending

    store = read_only_context(parser).store
    labels = pending(store)
    rows: list[dict[str, Any]] = []
    for memory in store.load_many(sorted(labels)):
        label = labels[memory.id]
        rows.append(
            {
                "id": memory.id,
                "summary": _first_line(memory.body),
                "tools": list(label.tools),
                "owner_lines": len(label.owner_lines),
            }
        )
    if json_out:
        print(json.dumps(rows, indent=2, ensure_ascii=False))
        return
    if not rows:
        print("No memories are waiting for your confirmation.")
        return
    for row in rows:
        print(printable(f"{row['id']}  after {', '.join(row['tools'])}"))
        print(printable(f"    {row['summary']}"))


def confirm(memory_id: str, *, stdin: TextIO, stdout: TextIO) -> int:
    """Confirm one waiting memory; the exit code. 2 without a terminal on
    both ends, for an id that is not active, when the typed id does not
    match, or when the memory is not the one printed any more; 0 when
    confirmed or when nothing waits on the id."""
    from ..handlers.slots import beside
    from ..models import LinkType, MemoryLink
    from ..outside_input import confirm as _confirm
    from ..outside_input import withheld
    from ..store_returned import LINK_CAP
    from .project_cmd import read_model

    if not (stdin.isatty() and stdout.isatty()):
        print(
            "bettermemory outside confirm needs a terminal: run it yourself, "
            "not through an agent.",
            file=sys.stderr,
        )
        return 2
    ctx = cli_context()
    try:
        memory = ctx.store.load_one(memory_id)
    except (KeyError, ValueError):
        print(f"No active memory with id {memory_id}.", file=sys.stderr)
        return 2
    label = withheld(ctx.store, [memory_id]).get(memory_id)
    if label is None:
        print(f"{memory_id} is not waiting for confirmation.", file=stdout)
        return 0
    # What outside content may have put there: a control sequence in it could
    # hide from the owner what they are asked to confirm.
    after = printable(", ".join(label.tools) or "an outside tool")
    print(f"Written after: {after}", file=stdout)
    print("", file=stdout)
    for line in memory.body.split("\n"):
        print(printable(line), file=stdout)
    print("", file=stdout)
    before = beside(ctx.store, read_model(ctx), memory)
    for held in before:
        said = printable(_first_line(held.body))
        print(f"It takes the place of {held.id}: {said}", file=stdout)
        print("", file=stdout)
    print("Type the id to confirm, anything else to cancel: ", end="", file=stdout)
    stdout.flush()
    if typed_id(stdin.readline().strip()) != memory_id:
        print("Not confirmed.", file=stdout)
        return 2
    links = [
        MemoryLink(
            type=LinkType.SUPERSEDES, target_id=held.id, note="confirmed by the user"
        )
        for held in before
    ]
    with ctx.store.batch():
        # The session that wrote it can rewrite it while the user reads.
        now = next(iter(ctx.store.load_many([memory_id])), None)
        if now is None or now.updated != memory.updated:
            print(
                "Not confirmed: the memory was changed or removed while you read "
                "it. Run this again to read it as it is now.",
                file=stdout,
            )
            return 2
        _confirm(cli_recorder(ctx, attribution="cli_outside_confirm"), memory_id)
        if links:
            ctx.store.update(
                memory.model_copy(update={"links": [*memory.links, *links][:LINK_CAP]}),
                preserve_verification=True,
            )
    print(f"Confirmed {memory_id}.", file=stdout)
    return 0


__all__ = ["HELP", "add_subparser", "confirm", "run"]
