"""`bettermemory remote`: this store for Claude's apps on the web and phone.

Two processes run it. `serve` holds the store and answers on a socket in the
file system; `door` answers the internet, holds nothing and asks `serve`. Run
them as two users, so that whoever takes over the door still has no store.
`connect NAME` prints the code that lets one app in, `disconnect` and `close`
put it out. An agent runs all of these; the owner types the code.
"""

from __future__ import annotations

import argparse
import asyncio
import contextlib
import json
import logging
import signal
import sys
from collections.abc import Coroutine
from datetime import datetime
from pathlib import Path
from typing import TYPE_CHECKING, Any

from ..config import load_config
from ._common import cli_context

if TYPE_CHECKING:
    from ..remote.access import Access

HELP = (
    "Serve this store to Claude's apps on the web and phone, one connection "
    "for each. Subcommands: serve, door, connect, list, disconnect, undo, close."
)
SOCKET = "service.sock"


def add_subparser(
    sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> argparse.ArgumentParser:
    parser = sub.add_parser("remote", help=HELP, description=HELP)
    remote = parser.add_subparsers(dest="remote_cmd")

    def command(name: str, text: str) -> argparse.ArgumentParser:
        return remote.add_parser(name, help=text, description=text)

    serving = command(
        "serve", "Hold the store and answer the door on a socket in the file system."
    )
    opening = command(
        "door",
        "Answer the internet and ask `serve`. Needs neither the store nor its key: "
        "run it as a user that can read neither.",
    )
    for each in (serving, opening):
        each.add_argument(
            "--socket",
            type=Path,
            metavar="PATH",
            help="Where the two meet; by default beside the store.",
        )
        each.add_argument(
            "--redirect",
            action="append",
            default=[],
            metavar="URL",
            help="Another app's return address to allow, beside Claude's.",
        )
    opening.add_argument(
        "--url",
        required=True,
        help="The address apps reach it at, like https://memory.example.com. The "
        "one to enter in Claude has /mcp behind it.",
    )
    opening.add_argument(
        "--host", default="127.0.0.1", help="The address to listen on."
    )
    opening.add_argument("--port", type=int, default=8791)

    connecting = command(
        "connect",
        "Print a code that connects one app: the owner types it into the page the app "
        "opens. It works once and for an hour.",
    )
    connecting.add_argument("name", help="What to call it, like personal or work.")
    which = connecting.add_mutually_exclusive_group()
    which.add_argument(
        "--project",
        action="append",
        default=[],
        metavar="NAME",
        help="A project it may read and write, beside what holds for all work and "
        "the projects it makes itself. Repeat for more.",
    )
    which.add_argument(
        "--every-project", action="store_true", help="Let it into every project."
    )
    connecting.add_argument(
        "--reads",
        type=int,
        metavar="N",
        help="Different memories it may read in a day (300).",
    )
    listing = command("list", "Print the connections and when each was last used.")
    listing.add_argument("--json", action="store_true", help="Emit JSON.")
    ending = command(
        "disconnect",
        "End a connection at once. What it did stays; `undo` takes that back.",
    )
    ending.add_argument("name")
    undoing = command(
        "undo",
        "Take back everything a connection did: what it saved, changed and removed. "
        "Without --yes, only say what that is.",
    )
    undoing.add_argument("name")
    undoing.add_argument("--yes", action="store_true", help="Do it.")
    command("close", "End every connection and every unused code at once.")
    return parser


def run(args: argparse.Namespace, *, sub_parser: argparse.ArgumentParser) -> None:
    command = args.remote_cmd
    if command is None:
        sub_parser.print_help()
        return
    try:
        if command == "serve":
            _serve(args)
        elif command == "door":
            _door(args)
        else:
            _owner(command, args)
    except ValueError as exc:
        sys.stderr.write(f"bettermemory: {exc}\n")
        raise SystemExit(1) from None


def _base() -> Path:
    return load_config().resolved_directory() / "remote"


def _access() -> Access:
    from ..remote.access import Access

    return Access(_base() / "access.sqlite")


def _owner(command: str, args: argparse.Namespace) -> None:
    access = _access()
    if command == "connect":
        from ..remote.access import READS

        if args.reads is not None and args.reads < 1:
            raise ValueError("--reads is a number from 1")
        code = access.code(
            args.name,
            None if args.every_project else args.project,
            args.reads or READS,
        )
        reaches = (
            "every project"
            if args.every_project
            else ", ".join(["what holds for all work", *args.project])
        )
        print(code)
        print(f"Connects {args.name} to {reaches}. Works once, for an hour.")
    elif command == "list":
        found = access.connections()
        if args.json:
            print(json.dumps([vars(c) for c in found], indent=2))
            return
        for c in found:
            reach = "every project" if c.projects is None else ", ".join(c.projects)
            print(
                f"{c.name}  {c.app}  last used {_day(c.seen)}, ends "
                f"{_day(min(c.made + _last(), c.seen + _idle()))}  {reach or 'all work'}"
            )
        if not found:
            print("No connection.")
    elif command == "disconnect":
        if not access.disconnect(args.name):
            raise ValueError(f"there is no connection {args.name!r}")
        print(f"{args.name} is out.")
    elif command == "undo":
        _undo(args)
    elif command == "close":
        print(f"{access.close()} connections ended.")


def _undo(args: argparse.Namespace) -> None:
    from ..remote.undo import undo

    done = undo(cli_context().store, args.name, apply=args.yes)
    for what, ids in (
        ("saved, taken out", done.saved),
        ("changed, put back", done.changed),
        ("removed, brought back", done.removed),
        ("failed", done.failed),
    ):
        if ids:
            print(f"{what if args.yes else what.split(',')[0]}: {len(ids)}")
            for one in ids:
                print(f"  {one}")
    if not (done.saved or done.changed or done.removed):
        print(f"{args.name} did nothing that is still there.")
    elif not args.yes:
        print("Nothing was changed. Add --yes to take it back.")
    if done.failed:
        raise SystemExit(1)


def _last() -> float:
    from ..remote.access import LAST_SECONDS

    return LAST_SECONDS


def _idle() -> float:
    from ..remote.access import IDLE_SECONDS

    return IDLE_SECONDS


def _day(at: float) -> str:
    return datetime.fromtimestamp(at).strftime("%Y-%m-%d")


def _logged() -> None:
    logging.basicConfig(
        level=logging.INFO,
        stream=sys.stderr,
        format="%(asctime)s [%(levelname)s] %(name)s: %(message)s",
    )
    # The SDK reports each request's transport as a session that ended.
    logging.getLogger("mcp").setLevel(logging.WARNING)


def _until_told(work: Coroutine[Any, Any, None]) -> None:
    """Run `work` until it ends or the process is told to."""

    async def main() -> None:
        task = asyncio.ensure_future(work)
        loop = asyncio.get_running_loop()
        for sign in (signal.SIGTERM, signal.SIGINT):
            loop.add_signal_handler(sign, task.cancel)
        with contextlib.suppress(asyncio.CancelledError):
            await task

    asyncio.run(main())


def _serve(args: argparse.Namespace) -> None:
    from ..remote.service import Service

    _logged()
    context = cli_context()
    base = context.directory / "remote"
    service = Service(
        config=context.config,
        store=context.store,
        base=base,
        redirects=tuple(args.redirect),
    )
    _until_told(service.run(args.socket or base / SOCKET))


def _door(args: argparse.Namespace) -> None:
    import uvicorn

    from ..remote.door import Door

    _logged()
    door = Door(
        url=args.url,
        socket=args.socket or _base() / SOCKET,
        redirects=tuple(args.redirect),
    )
    uvicorn.run(
        door,
        host=args.host,
        port=args.port,
        log_level="warning",
        access_log=False,
        server_header=False,
        proxy_headers=False,
        lifespan="on",
        limit_concurrency=100,
        timeout_keep_alive=30,
        timeout_graceful_shutdown=10,
        h11_max_incomplete_event_size=32 * 1024,
    )
