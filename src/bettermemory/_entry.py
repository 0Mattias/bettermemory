"""The process entry point behind the ``bettermemory`` script and
``python -m bettermemory``.

The hook words are dispatched before the CLI package is imported, so a
hook pays the interpreter and the standard library and nothing else
(`_daemon_client` says why that matters). Everything else goes to
`cli.main`, which routes the hook words the same way
(`route_hook_word`), so `bettermemory.server:main` and an in-process
`cli.main` reach the one implementation, `_daemon_client.hook_main`.
"""

from __future__ import annotations

import os
import sys


def route_hook_word(argv: list[str]) -> None:
    """Exit through `_daemon_client.hook_main` when `argv` starts with a
    hook word (`_daemon_client.HOOK_WORDS`: ``hook`` and its three 8.x
    aliases); return otherwise. The one place the words are routed."""
    if not argv:
        return
    from ._daemon_client import HOOK_WORDS

    if argv[0] in HOOK_WORDS:
        from ._daemon_client import hook_main

        sys.exit(hook_main(argv))


def _without_an_empty_home() -> None:
    """Drop a ``HOME`` that is set to nothing, as a service manager or a
    container leaves it: ``~`` was the root folder then, and the store
    ``/.claude-memory``. Unset, it is the account's own home."""
    if not os.environ.get("HOME", "unset"):
        del os.environ["HOME"]


def _said_no(exc: Exception) -> bool:
    """Whether the machine refused `exc`'s command: a folder its account may
    not write to, a full disk, a store file another process holds. Said in one
    line; anything else is a fault of ours and keeps its traceback."""
    import errno
    import sqlite3

    if isinstance(exc, OSError):
        return exc.errno in (errno.EACCES, errno.EPERM, errno.EROFS, errno.ENOSPC)
    # The low byte of an extended code is its primary one.
    return (getattr(exc, "sqlite_errorcode", 0) & 0xFF) in (
        sqlite3.SQLITE_READONLY,
        sqlite3.SQLITE_BUSY,
        sqlite3.SQLITE_FULL,
        sqlite3.SQLITE_CANTOPEN,
        sqlite3.SQLITE_IOERR,
    )


def main() -> None:
    _without_an_empty_home()
    route_hook_word(sys.argv[1:])
    import sqlite3

    from ._paths import PathRefusedError
    from .cli import main as cli_main
    from .config import ConfigError, default_config_path

    try:
        cli_main()
    except PathRefusedError as exc:
        sys.exit(f"bettermemory: {exc}")
    except ConfigError as exc:
        sys.exit(f"bettermemory: the config does not load: {exc}")
    except OSError as exc:
        if exc.filename == str(default_config_path()):
            sys.exit(f"bettermemory: the config does not load: {exc}")
        if not _said_no(exc):
            raise
        sys.exit(f"bettermemory: {exc}")
    except sqlite3.OperationalError as exc:
        if not _said_no(exc):
            raise
        sys.exit(f"bettermemory: the store file: {exc}")


__all__ = ["main", "route_hook_word"]
