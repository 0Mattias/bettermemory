"""`bettermemory care`: the night work on a store (`care`).

`next` prints a page of memories with what is asked about them, `apply`
takes the answers, `log` shows what every run changed and `undo` puts one
back. The reading in between is done by whoever runs the command: an agent
that is asked to look after the memory, or a machine that is on at night
and pipes the page to a model. Nothing here calls one.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any, NoReturn

from ._common import cli_context, cli_recorder

HELP = (
    "Look after the memory: words that people would ask with, marks that "
    "hide a memory still true, and facts the code has outgrown. `next` "
    "prints memories to read, with what to answer; `apply` takes the "
    "answers; `log` shows every change and `undo` puts a run back. Nothing "
    "is ever removed, and your rules are never changed."
)


def add_subparser(
    sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> argparse.ArgumentParser:
    """Register the ``care`` group and its subcommands."""
    parser = sub.add_parser("care", help=HELP, description=HELP)
    care_sub = parser.add_subparsers(dest="care_cmd")
    next_help = (
        "Print the next memories to read as JSON, with what to answer under "
        '"how". Exit 3 when nothing waits.'
    )
    following = care_sub.add_parser("next", help=next_help, description=next_help)
    following.add_argument(
        "--limit",
        type=int,
        default=20,
        metavar="N",
        help="At most N memories that nobody has read yet. Default: 20.",
    )
    apply_help = (
        "Check the answers to a page and write them. An answer that is "
        "refused is named and leaves its memory waiting; the others are "
        "written. Exit 2 when the answers can't be read at all."
    )
    applying = care_sub.add_parser("apply", help=apply_help, description=apply_help)
    applying.add_argument(
        "file",
        nargs="?",
        default="-",
        metavar="FILE",
        help="The answers, one JSON object. Default: standard input.",
    )
    applying.add_argument(
        "--json", action="store_true", help="Emit JSON instead of text."
    )
    log_help = "Show what each run changed, newest first."
    logging = care_sub.add_parser("log", help=log_help, description=log_help)
    logging.add_argument("run", nargs="?", metavar="RUN", help="Only this run.")
    logging.add_argument(
        "--json", action="store_true", help="Emit JSON instead of text."
    )
    undo_help = (
        "Put back everything a run changed, but for the memories somebody "
        "changed since, which it names."
    )
    undoing = care_sub.add_parser("undo", help=undo_help, description=undo_help)
    undoing.add_argument("run", metavar="RUN", help="The run's name, from `care log`.")
    return parser


def run(args: argparse.Namespace, *, sub_parser: argparse.ArgumentParser) -> None:
    """Dispatch ``bettermemory care``."""
    command = args.care_cmd
    if command == "next":
        _next(limit=max(1, min(args.limit, 100)))
    elif command == "apply":
        _apply(args.file, json_out=args.json)
    elif command == "log":
        _log(args.run, json_out=args.json)
    elif command == "undo":
        _undo(args.run)
    else:
        sub_parser.print_help()


def _refuse(message: str) -> NoReturn:
    print(f"bettermemory care: {message}", file=sys.stderr)
    raise SystemExit(2)


def _next(*, limit: int) -> None:
    from ..care import HOW, page
    from .project_cmd import read_model

    ctx = cli_context()
    recorder = cli_recorder(ctx, attribution="cli_care")
    try:
        given = page(ctx.store, read_model(ctx), recorder, limit=limit)
    except ValueError as exc:
        _refuse(str(exc))
    if given is None:
        print("Nothing waits: every memory has been read.", file=sys.stderr)
        raise SystemExit(3)
    sys.stdout.write(
        json.dumps({"how": HOW, **given}, indent=1, ensure_ascii=False) + "\n"
    )


def _answers(file: str) -> dict[str, Any]:
    """The one JSON object in `file`, or in the text a model wrote around it."""
    try:
        text = sys.stdin.read() if file == "-" else Path(file).read_text("utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        _refuse(f"the answers can't be read ({type(exc).__name__})")
    start = text.find("{")
    try:
        reply, _end = json.JSONDecoder().raw_decode(text[start:] if start >= 0 else "")
    except ValueError:
        reply = None
    if not isinstance(reply, dict):
        _refuse("the answers aren't one JSON object")
    answers: dict[str, Any] = reply
    return answers


def _apply(file: str, *, json_out: bool) -> None:
    from ..care import apply

    reply = _answers(file)
    ctx = cli_context()
    recorder = cli_recorder(ctx, attribution="cli_care")
    try:
        done = apply(ctx.store, recorder, reply)
    except ValueError as exc:
        _refuse(str(exc))
    if json_out:
        print(
            json.dumps(
                {
                    "run": done.run,
                    "words": done.words,
                    "changes": done.changes,
                    "refused": done.refused,
                    "look": done.look,
                },
                indent=2,
                ensure_ascii=False,
            )
        )
        return
    print(
        f"Run {done.run}: {done.words} memories got other words, "
        f"{len(done.changes)} changed."
    )
    for change in done.changes:
        _print_change(change)
    for item in done.look:
        print(f"  Look at {item['id']} yourself: {item['why']}")
    for line in done.refused:
        print(f"  Left out, {line}")


def _print_change(change: dict[str, Any]) -> None:
    print(f"  {change['id']}")
    if "after" in change:
        print(f"    was: {change['before']}")
        print(f"    now: {change['after']}")
    for name, label in (
        ("now_replaces", "now replaces"),
        ("no_longer_replaces", "no longer replaces"),
    ):
        if change.get(name):
            print(f"    {label}: {', '.join(change[name])}")
    if change.get("seen"):
        print(f"    seen: {change['seen']}")


def _log(run_name: str | None, *, json_out: bool) -> None:
    from ..care import log

    runs = log(cli_context().store, run_name)
    if json_out:
        print(json.dumps(runs, indent=2, ensure_ascii=False))
        return
    if not runs:
        print("Care hasn't changed anything here.")
        return
    for entry in runs:
        undone = set(entry.get("undone", ()))
        print(f"{entry['run']}  {entry['at']}")
        for change in entry["changes"]:
            if change["id"] in undone:
                print(f"  {change['id']}  (undone)")
            else:
                _print_change(change)
        for item in entry["look"]:
            print(f"  Look at {item['id']} yourself: {item['why']}")
            print(f"    {item['text']}")


def _undo(run_name: str) -> None:
    from ..care import undo

    ctx = cli_context()
    recorder = cli_recorder(ctx, attribution="cli_care")
    try:
        back, left = undo(ctx.store, recorder, run_name)
    except ValueError as exc:
        _refuse(str(exc))
    print(f"Put back {len(back)}.")
    for memory_id in left:
        print(f"  {memory_id} was changed since, or removed, so it stays as it is.")
