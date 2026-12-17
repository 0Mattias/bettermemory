"""`bettermemory external` and `bettermemory external-check`.

`external-check` is the PostToolUse hook target that labels a memory a
session wrote after reading outside content; the logic lives in
`bettermemory.external_input`. `external` is the owner's side: list the
labeled memories still waiting, and confirm one so it rejoins the rule
restatement, the session-start standing tier and prompt recall.

Confirming is deliberately a terminal-only act. The agent that wrote the
memory can run shell commands, so `confirm` refuses unless both stdin
and stdout are a terminal and the owner types the id back. That is
defense in depth, not a boundary: an agent with a pseudo-terminal can
still drive it, which the PR that adds this says plainly.
"""

from __future__ import annotations

import argparse
import sys
from typing import Any, TextIO

from ..models import ExternalInput, utcnow
from ._common import cli_context


def add_check_subparser(
    sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> argparse.ArgumentParser:
    """Register the ``external-check`` subparser."""
    help_text = (
        "Label a memory written after the session read outside content. "
        "Intended as a Claude Code PostToolUse hook on bettermemory's "
        "memory_write, memory_write_confirm and memory_update: reads the "
        "hook's stdin JSON (`tool_name`, `tool_response`, "
        "`transcript_path`), and when the transcript shows a WebFetch, "
        "WebSearch or another server's MCP tool before the write, marks "
        "the committed memory `external input, unconfirmed`. Prints "
        "nothing. Always exits 0 so a hook misfire never blocks a tool call."
    )
    return sub.add_parser("external-check", help=help_text, description=help_text)


def run_check(args: argparse.Namespace) -> None:
    """Dispatch handler for ``bettermemory external-check``."""
    del args
    from ..external_input import main as _main

    raise SystemExit(_main())


def add_subparser(
    sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> argparse.ArgumentParser:
    """Register the ``external`` subparser (with list/confirm)."""
    help_text = (
        "Review memories labeled `external input, unconfirmed`. Those "
        "stay stored and searchable but are left out of rule "
        "restatement, the session-start standing tier and prompt-recall "
        "snippets until confirmed here. Subcommands: list, confirm."
    )
    parser = sub.add_parser("external", help=help_text, description=help_text)
    external_sub = parser.add_subparsers(dest="external_cmd")

    list_help = "Print labeled memories still waiting for confirmation."
    list_parser = external_sub.add_parser("list", help=list_help, description=list_help)
    list_parser.add_argument(
        "--all",
        action="store_true",
        help="Include labeled memories already confirmed.",
    )
    list_parser.add_argument(
        "--json",
        action="store_true",
        help="Emit JSON instead of human-readable text.",
    )

    confirm_help = (
        "Confirm one labeled memory so it is treated like any other. "
        "Needs a terminal on stdin and stdout, and asks you to type the "
        "id back, so the session that wrote the memory cannot confirm it "
        "in passing."
    )
    confirm_parser = external_sub.add_parser(
        "confirm", help=confirm_help, description=confirm_help
    )
    confirm_parser.add_argument("id", metavar="ID", help="Id of the memory.")
    return parser


def run(
    args: argparse.Namespace,
    *,
    root_parser: argparse.ArgumentParser,
    sub_parser: argparse.ArgumentParser,
) -> None:
    """Dispatch handler for ``bettermemory external``."""
    if args.external_cmd == "list":
        _cli_list(include_confirmed=args.all, json_out=args.json)
        return
    if args.external_cmd == "confirm":
        code = confirm(args.id, stdin=sys.stdin, stdout=sys.stdout)
        if code:
            root_parser.exit(code)
        return
    sub_parser.print_help()


def _cli_list(*, include_confirmed: bool, json_out: bool) -> None:
    import json as _json

    from .._response import external_input_to_dict

    store = cli_context().store
    rows: list[dict[str, Any]] = []
    for _path, memory in store.iter_active():
        label = memory.external_input
        if label is None:
            continue
        if label.confirmed_at is not None and not include_confirmed:
            continue
        rows.append(
            {
                "id": memory.id,
                "summary": _first_line(memory.body),
                **(external_input_to_dict(memory) or {}),
            }
        )
    rows.sort(key=lambda row: row["seen_at"] or "")
    if json_out:
        print(_json.dumps(rows, indent=2))
        return
    if not rows:
        print("No memories waiting for confirmation.")
        return
    for row in rows:
        state = "confirmed" if row["confirmed_at"] else "unconfirmed"
        print(f"{row['id']}  [{state}]  after {', '.join(row['tools'])}")
        print(f"    {row['summary']}")


def _first_line(body: str, limit: int = 100) -> str:
    line = body.strip().splitlines()[0] if body.strip() else ""
    return line if len(line) <= limit else line[: limit - 1] + "…"


def confirm(memory_id: str, *, stdin: TextIO, stdout: TextIO) -> int:
    """Confirm one labeled memory. Returns the process exit code.

    Split out of `run` so tests can hand it fake streams. Refuses (exit
    2) without a terminal on both ends, when the id is not active, or
    when the typed id does not match; a memory with no label, or one
    already confirmed, is a no-op (exit 0).
    """
    from ..store import MemoryNotFoundError

    if not (stdin.isatty() and stdout.isatty()):
        print(
            "bettermemory external confirm needs a terminal: run it yourself, "
            "not through an agent.",
            file=sys.stderr,
        )
        return 2
    store = cli_context().store
    try:
        memory = store.load_one(memory_id)
    except (MemoryNotFoundError, KeyError, ValueError):
        print(f"No active memory with id {memory_id}.", file=sys.stderr)
        return 2
    label = memory.external_input
    if label is None:
        print(f"{memory_id} carries no external-input label.", file=stdout)
        return 0
    if label.confirmed_at is not None:
        print(f"{memory_id} is already confirmed.", file=stdout)
        return 0
    print(f"Written after: {', '.join(label.tools) or 'unknown'}", file=stdout)
    print("", file=stdout)
    print(memory.body, file=stdout)
    print("", file=stdout)
    print("Type the id to confirm, anything else to cancel: ", end="", file=stdout)
    stdout.flush()
    typed = stdin.readline().strip()
    if typed != memory_id:
        print("Not confirmed.", file=stdout)
        return 2
    store.set_external_input(
        memory_id,
        ExternalInput(
            tools=list(label.tools),
            seen_at=label.seen_at,
            confirmed_at=utcnow(),
        ),
    )
    print(f"Confirmed {memory_id}.", file=stdout)
    return 0


__all__ = [
    "add_check_subparser",
    "add_subparser",
    "confirm",
    "run",
    "run_check",
]
