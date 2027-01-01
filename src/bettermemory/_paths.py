"""Whether one recorded path lies at or below another, read the one way.

Recorded paths cross machines: a record written on Windows is read on
macOS and the reverse, and a view recorded on one machine is compared with
a path recorded on another. So separators are read off the spelling,
never off the host: a POSIX root uses `/`, while a Windows spelling can
use either slash. A backslash in a POSIX name is data (ENG-254). `inside`
is that one rule (`norm` the trailing-separator trim it compares under).

The membership family reads it (`membership_records`), and so does
verify's claim anchoring (`verify_anchoring.Anchoring.translate`), which
asks it whether a path lies under a recorded view before the model
translates the path: the two must agree on what "below the root" means on
every host (ENG-166). It lives apart from both so that the verify family,
on the hook path, reads the rule without importing the membership family
and the store behind it. `home_folder` is the one read of the home folder
that answers where there is none, and `app_folder` the one place that
asks `platformdirs`, imported only then: the module itself imports the
standard library alone.
"""

from __future__ import annotations

import contextlib
import os
from pathlib import Path
from typing import Literal


def home_folder() -> str | None:
    """The home folder as `Path.home` spells it, or None where none is known:
    ``HOME`` unset and an account the password file does not name, as in a
    container started under a bare user id. Whatever only compares a path
    with the home, or shortens one to ``~``, does without it there."""
    try:
        return str(Path.home())
    except RuntimeError:
        return None


def names_a_variable(path: str) -> bool:
    """Whether a configured path begins with a variable, ``$HOME/x``,
    ``${HOME}/x`` or ``%USERPROFILE%\\x``. A config file and the ``env``
    block of a client's config go through no shell, so nothing expands it,
    and read as a relative path it names a folder of that very name inside
    whatever folder a session runs in: a store of its own for each. A
    variable further in stays a plain name, since such a path is one place."""
    return path.startswith("$") or (path.startswith("%") and "%" in path[1:])


#: Where the memories are that were saved under such a path: whoever only
#: mends the line opens an empty store and takes them for lost.
KEPT_THERE = (
    "an earlier version made a folder of this very name in each folder a session "
    "ran in, and what it saved is still there: move the one to keep to the path "
    "you write"
)


class PathRefusedError(ValueError):
    """A configured path no store is opened on. Its text says what to write
    instead (`fix`, where it is apart), so `_entry.main` ends a command with
    it and no traceback."""

    def __init__(self, what: str, fix: str | None = None) -> None:
        super().__init__(what if fix is None else f"{what}: {fix}")
        self.what, self.fix = what, fix


def refuse_a_variable(source: str, path: str) -> None:
    """`PathRefusedError` for a path variable's value `names_a_variable`."""
    if names_a_variable(path):
        raise PathRefusedError(
            f"{source} is set to {path}, and nothing expands a variable there: "
            f"write the whole path, or one that begins with ~ ({KEPT_THERE})"
        )


def expand_home(path: str) -> str:
    """`os.path.expanduser` of a path a memory names. ``~$`` opens no home:
    an office program names its lock files so (``~$report.docx``), and on
    Windows any name behind the ``~`` reads as an account's."""
    return path if path.startswith("~$") else os.path.expanduser(path)


def below_home(path: Path, source: str) -> Path:
    """`path`, which the setting `source` names, with a leading ``~`` as the
    home folder. `PathRefusedError` where there is no such home: this
    account's own is not known (`home_folder`), or ``~name`` names nobody."""
    try:
        return path.expanduser()
    except RuntimeError as exc:
        if path.parts[0] == "~":
            what = f"no home folder is known for this account, and {source} needs one"
            fix = "set HOME, or set BETTERMEMORY_DIR to a whole path"
        else:
            what = f"{source} is {path}, and there is no such home folder"
            fix = "write the whole path, or ~ alone for your own home folder"
        raise PathRefusedError(what, fix) from exc


def app_folder(kind: Literal["config", "state"]) -> Path:
    """This account's own folder for bettermemory's settings and keys
    (``config``) or for what a running daemon keeps (``state``), where
    `platformdirs` places it. `PathRefusedError` where that is under a home
    that is not known: it raises there, and its earlier versions gave a
    folder named ``~`` in the working directory."""
    import platformdirs

    find = (
        platformdirs.user_config_dir
        if kind == "config"
        else platformdirs.user_state_dir
    )
    folder = "~"
    with contextlib.suppress(RuntimeError):
        folder = find("bettermemory")
    if folder.startswith("~"):
        raise PathRefusedError(
            "no home folder is known for this account, and bettermemory's own "
            f"{kind} folder needs one",
            "set HOME to a folder this account can write",
        )
    return Path(folder)


def norm(path: str) -> str:
    """Trim the spelling's trailing separators, keeping filesystem roots."""
    separators = "/" if path.startswith("/") else "/\\"
    stripped = path.rstrip(separators)
    if (
        len(stripped) == 2
        and stripped[0].isalpha()
        and stripped[1] == ":"
        and len(path) > 2
        and path[2] in "/\\"
    ):
        return path[:3]
    return stripped or path


def inside(path: str, root: str) -> bool:
    """`path` is `root` or below it, in the root spelling's separators.

    Compared as spelled, after `norm`: no case is folded, no ``..`` is
    resolved and no link is followed, since a recorded path may name a
    tree this machine has never had. One spelling of a path in mixed
    separators (``C:\\w/app``) does not meet its uniform twin
    (``C:\\w\\app``)."""
    path, root = norm(path), norm(root)
    separators = "/" if root.startswith("/") else "/\\"
    return path == root or any(
        path.startswith(root if root.endswith(sep) else root + sep)
        for sep in separators
    )


def basename(path: str) -> str:
    """The last recorded component, preserving POSIX backslashes."""
    spelled = norm(path)
    if not spelled.startswith("/"):
        spelled = spelled.replace("\\", "/")
    return spelled.rstrip("/").rsplit("/", 1)[-1] or path
