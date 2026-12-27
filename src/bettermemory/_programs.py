"""Where the package looks for a program it runs or names in a config:
the folders PATH names by an absolute path, and nowhere else.

A relative entry on PATH, an empty one (a stray ``:``) and ``.`` all mean
the folder the command stands in, and on Windows that folder is searched
before PATH without being named there. The git to run, and the bettermemory
`init` writes into a client's config, are the user's own programs, not
files of the checkout they stand in.
"""

from __future__ import annotations

import os
import sys
from types import ModuleType

#: Windows' own PATHEXT, for an environment that has none.
_PATHEXT = ".COM;.EXE;.BAT;.CMD"


def absolute(path: str, flavour: ModuleType = os.path) -> bool:
    """Whether `path` names one file wherever it is read from: absolute,
    and on Windows with its drive (``C:/x``, ``\\\\server\\share\\x``). A
    path rooted with no drive (``/x``) names a file on the drive the
    reader stands on; Python before 3.13 took it for absolute on Windows
    and 3.13 does not, so the rule is spelled here, not left to
    ``isabs``. Git for Windows names its files with their drive."""
    if flavour.sep == "\\":
        drive, rest = flavour.splitdrive(path)
        return bool(drive) and rest[:1] in ("\\", "/")
    return bool(flavour.isabs(path))


def folders(path: str) -> list[str]:
    """The entries of a PATH that are absolute, in order, as written. The
    question is put to a file in the entry: ``\\\\server\\share`` holds
    files with one place each, and ``C:`` is a relative folder."""
    return [
        entry
        for entry in path.split(os.pathsep)
        if absolute(os.path.join(entry, "x"), os.path)
    ]


def environment() -> dict[str, str]:
    """This process's environment with only the absolute folders on PATH,
    for a program that starts others by name (git starts ssh)."""
    env = os.environ.copy()
    path = env.get("PATH")
    if path is not None:
        env["PATH"] = os.pathsep.join(folders(path))
    return env


#: Settings before the arguments of a git that runs in a store. The store
#: may have come with a project, and files in it can look to git like a
#: repository of its own, whose config names programs to run:
#: ``safe.bareRepository=explicit`` (git 2.38) takes only a ``.git`` for
#: one, which no project can carry, and ``core.fsmonitor=false`` starts no
#: file watcher whatever the config says.
STORE_GIT_CONFIG = (
    "-c",
    "safe.bareRepository=explicit",
    "-c",
    "core.fsmonitor=false",
)


def _names(program: str) -> list[str]:
    """The file names `program` may have: itself, and on Windows, where it
    names no extension, one for each of PATHEXT's."""
    if os.path.sep != "\\" or os.path.splitext(program)[1]:
        return [program]
    extensions = os.environ.get("PATHEXT") or _PATHEXT
    return [program + e for e in extensions.split(os.pathsep) if e]


def _default_path() -> str:
    """The PATH of an environment that sets none, as `shutil.which` has it."""
    if sys.platform != "win32":
        try:
            return os.confstr("CS_PATH") or ""
        except (AttributeError, ValueError):
            pass
    return os.defpath


def find(program: str, path: str | None = None) -> str | None:
    """The full path of the first runnable `program` in the absolute
    folders of `path` (default: the environment's PATH), links not
    followed; None where they hold none."""
    if path is None:
        path = os.environ.get("PATH")
    if path is None:
        path = _default_path()
    names = _names(program)
    for folder in folders(path):
        for name in names:
            found = os.path.join(folder, name)
            if (
                os.path.exists(found)
                and os.access(found, os.F_OK | os.X_OK)
                and not os.path.isdir(found)
            ):
                return found
    return None
