"""The commit HEAD names, and a change signature, read from the
repository's files.

A warm daemon keys its caches on the commit HEAD names, and asks, for its
origin cache and at the end of each search that fills its commit-drift
memo, whether a file that names the head or holds the repository's
configuration has changed. Git answers both at the cost of a process per
question. The answers sit in a few small files: the ``.git`` entry that
names the git directory, the ``HEAD`` file in it, the loose ref HEAD names
or its line in ``packed-refs``, and the repository's ``config``. This
module reads them with the standard library and no subprocess, and answers
only where the files settle the question the way git's own reader does.
Everywhere else it returns None, and the caller asks git.

Discovery (`find_gitdir`, `gitdir_at`) follows ``setup_git_directory_gently``
in git's ``setup.c``. Walking up from the resolved start directory, it
takes the first ``.git`` directory that passes ``is_git_directory`` (a
``HEAD`` that ``validate_headref`` accepts, ``objects`` and ``refs``
directories in the common directory; `gitfile_rule._git_directory`, which
membership's rule stops its walk by too) or ``.git`` file of the form
``gitdir: <path>``, and it stops where git stops: below a
``GIT_CEILING_DIRECTORIES`` entry, which git honours only as a strict
ancestor of the directory it probes, and at a filesystem boundary. It
declines wherever git would refuse the repository, would consult state
these files do not hold, or would block: an environment variable that
moves discovery (`_DISCOVERY_ENV`), a ``.git`` entry git would die on or
skip, a bare repository or the inside of a git directory, a path the
effective user does not own (git then reads ``safe.directory`` from the
user's configuration), a FIFO or a device where git opens a file, and
every platform but POSIX, where git's ownership check reads security
descriptors.

`locate` answers a different question, for a caller that reads a
repository's objects and refs and runs nothing it configures (verify's
sparse-checkout and cited-commit reads, design 3.6): where the files of
the repository whose working tree holds a directory are. It reads the
``.git`` entry as discovery does and stops where the walk stops, but it
answers on every platform and for a repository another user owns, since
git's ownership refusal guards against running what a foreign
repository's configuration names, which reading files never does
(`gitobjects`, design 3.1, E20 f).

Every reader here follows a ``.git`` entry only where membership does
(`gitfile_rule.reading_at`, ENG-193). Git follows any ``.git`` file or
link, so a folder holding one that names another checkout's git
directory (a planted file in an extracted archive, a link to another
tree's ``.git``, a pointer at a git directory kept apart that is
recorded for another folder) reads to git as that checkout. Membership
refuses such an entry (ENG-158, ENG-206), and the origin family, which
reads its repository through this module, carried that checkout's
toplevel and HEAD as a record's origin, which verify anchoring reads.
At an entry membership refuses every reader here declines as it
declines wherever git's answer is not one to give, and `origin` runs no
git process there (`gitfile_rule.discovery_refusal`), so the folder's
origin is no repository's. A follow of a git directory kept apart that
no record names the folder for yet is followed as membership follows it
(its capture records the first tree it follows; this module writes no
record), except by `signature`, which reads it as undetermined: the
record sits outside every file a signature stamps. A caller asking
what git itself does in a folder, whatever membership follows (whether
a ``git add`` there writes into a repository's history), passes
``as_git`` to `locate`.

Resolution (`head_sha`, `head_ref`) follows ``refs_resolve_ref_unsafe``
over the files backend. A symbolic ``ref: <name>`` is read from the loose
ref file first, under the git directory for the per-worktree prefixes and
under the common directory otherwise, and from ``packed-refs`` when there
is no loose file. A loose ref that is itself symbolic is followed, and the
chain ends where git's does: five reads, HEAD's included. A name that
fails ``check_refname_format``, content of any other shape, a symbolic
link or any other file that is not regular where a ref file should be,
and any error other than a missing file decline the answer. `head_sha` answers only for a detached HEAD or a
branch under ``refs/heads/``: git refuses to write anything but a commit
to either (``write_ref_to_lockfile``), so the stored hash is the commit
``git rev-parse --verify HEAD^{commit}`` prints. Neither the object
database nor the repository's hash algorithm is consulted, so a ref
written by hand that names a missing object, or a hash of the other
algorithm's length, is returned as written; git writes neither.
`head_commit` answers where HEAD ends at a ref outside ``refs/heads/``
too, by reading the object the ref names through
`gitobjects.ObjectReader` and peeling a tag to its commit, as
``HEAD^{commit}`` does.
"""

from __future__ import annotations

import hashlib
import os
import re
import stat
import sys
import threading
from collections import OrderedDict
from collections.abc import Iterator
from itertools import pairwise
from dataclasses import dataclass
from pathlib import Path

from . import gitconfig, gitfile_rule
from ._fsutil import read_leading as _read
from ._location_probe import path_missing
from .gitfile_rule import (
    _HEADREF_READ,
    _REF_LIMIT,
    _SPACE,
    _git_common,
    _git_directory,
    _headref_content,
    _real,
    _Unsettled,
    _valid_headref,
)

__all__ = [
    "GitDir",
    "Signature",
    "Stamp",
    "discovery_moved",
    "find_gitdir",
    "gitdir_at",
    "head_bytes",
    "head_commit",
    "head_ref",
    "head_sha",
    "locate",
    "signature",
    "stamp",
]

# Environment variables under which git's discovery or its check of a
# candidate differs from the walk below: an explicit git directory, work
# tree or common directory, discovery across filesystems, and git's switch
# that treats every path as foreign-owned. ``GIT_OBJECT_DIRECTORY`` is not
# one: no git process the package runs is given it (`_git.SCRUBBED_ENV`,
# ENG-193), so git's check reads each candidate's own ``objects`` as the
# walk below does, and the objects read here (`gitobjects`) are the
# repository's own, which that git reads too.
_DISCOVERY_ENV = (
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_TEST_ASSUME_DIFFERENT_OWNER",
)

# A module constant, so a test can take the non-POSIX branch anywhere.
_POSIX = os.name == "posix"

# A full lowercase hash, the shape `origin.is_full_commit_sha` accepts: 40
# hex characters in a SHA-1 repository, 64 in a SHA-256 one.
_FULL_HASH = re.compile(rb"[0-9a-f]{40}(?:[0-9a-f]{24})?")

# SYMREF_MAXDEPTH in git's refs.h: at most five ref reads, HEAD's included.
_MAX_READS = 5

# The refs git keeps per worktree, under each worktree's own git directory.
_PER_WORKTREE = (b"refs/bisect/", b"refs/rewritten/", b"refs/worktree/")

# Bytes check_refname_format rejects anywhere in a name: ASCII control
# characters, DEL, space, and ~ ^ : ? * [ \ .
_BAD_REF_BYTES = frozenset(range(0x20)) | frozenset(b"\x7f ~^:?*[\\")

# git refuses a .git file over 1 MiB (read_gitfile_gently). packed-refs
# past its bound is read faster by git than here. A ref file's bound is
# `gitfile_rule`'s, whose reader this module shares (`_fsutil.read_leading`).
_GITFILE_LIMIT = 1 << 20
_PACKED_LIMIT = 1 << 26

#: ``(gitdir, head, config, head_file, refs, packed_refs, GIT_DIR,
#: GIT_WORK_TREE, GIT_CEILING_DIRECTORIES)``; see `signature`.
Signature = tuple[object, ...]

#: ``(st_mtime_ns, st_ctime_ns, st_size, st_ino, st_mode)``; see `stamp`.
Stamp = tuple[int, int, int, int, int]


@dataclass(frozen=True)
class GitDir:
    """Where a working tree's repository lives.

    `gitdir` holds HEAD and the per-worktree refs. `commondir` holds
    ``refs/``, ``packed-refs`` and ``config``: the git directory itself in
    a primary checkout or a submodule, the directory the ``commondir`` file
    names in a linked worktree. `worktree_root` is the directory that
    holds the ``.git`` entry; ``git rev-parse --show-toplevel`` names the
    same directory unless ``core.worktree`` or ``core.bare`` says
    otherwise, which this module does not read.
    """

    gitdir: Path
    commondir: Path
    worktree_root: Path


class _Undetermined:
    """The first slot of a signature the files cannot settle. An instance
    equals only itself and each `signature` call makes a new one, so no
    two such signatures compare equal."""

    __slots__ = ()

    def __repr__(self) -> str:
        return "<undetermined>"


# ---------------------------------------------------------------------------
# Reading
# ---------------------------------------------------------------------------


def stamp(path: str | bytes | os.PathLike[str], *, follow: bool = True) -> Stamp | None:
    """``(st_mtime_ns, st_ctime_ns, st_size, st_ino, st_mode)`` of `path`,
    or None when nothing is there; with `follow` False a symbolic link is
    stamped itself. A write moves the mtime and the ctime, a chmod the ctime
    and the mode, and a file replaced through a rename (how git writes HEAD,
    a ref, packed-refs and its config) has a new inode and ctime. Two stamps
    of one path therefore differ once any of these happened between them,
    except where the change fell within one tick of the filesystem's clock
    of the file's last one and kept the size and the inode number (a rewrite
    in place at the same size, a replacement that reused the number). Any
    other failure to stat raises OSError (a share that does not answer
    included, `path_missing`), and a path holding a NUL byte ValueError."""
    try:
        status = os.stat(path, follow_symlinks=follow)
    except (FileNotFoundError, NotADirectoryError) as exc:
        if not path_missing(exc):
            raise
        return None
    return (
        status.st_mtime_ns,
        status.st_ctime_ns,
        status.st_size,
        status.st_ino,
        status.st_mode,
    )


# ---------------------------------------------------------------------------
# Discovery
# ---------------------------------------------------------------------------


def _check_environment() -> None:
    if not _POSIX or any(name in os.environ for name in _DISCOVERY_ENV):
        raise _Unsettled


def _read_gitfile(entry: str, directory: str) -> tuple[str, str]:
    """git's ``read_gitfile_gently``: the resolved git directory a ``.git``
    file names, and its common directory. Every shape git dies on
    declines: a file over 1 MiB, no ``gitdir: `` prefix, an empty path,
    a path that is not a git directory."""
    content = _read(entry, _GITFILE_LIMIT)
    if len(content) > _GITFILE_LIMIT or not content.startswith(b"gitdir: "):
        raise _Unsettled
    body = content.rstrip(b"\r\n")
    if len(body) < 9 or b"\0" in body:
        raise _Unsettled
    target = os.fsdecode(body[8:])
    if not os.path.isabs(target):
        target = os.path.join(directory, target)
    # Git checks the path as written and then resolves it; a path that
    # does not resolve is no git directory either, so checking the
    # resolved path answers the same and gives the common directory git
    # derives from it.
    gitdir = _real(target)
    common = _git_directory(gitdir)
    if common is None:
        raise _Unsettled
    return gitdir, common


def _check_owner(*paths: str) -> None:
    """git's ``ensure_valid_ownership`` for a repository it need not look
    up in ``safe.directory``: every path, not followed through a symbolic
    link, belongs to the effective user. Git compares root's paths against
    ``SUDO_UID`` instead; that case declines."""
    if sys.platform == "win32":
        # Discovery declines off POSIX before it asks; the branch also keeps
        # the POSIX-only call below out of the Windows type check.
        raise _Unsettled
    uid = os.geteuid()
    if uid == 0 and "SUDO_UID" in os.environ:
        raise _Unsettled
    for path in paths:
        if os.lstat(path).st_uid != uid:
            raise _Unsettled


def _probe(
    directory: str,
    *,
    owner: bool = True,
    as_git: bool = False,
    stable: bool = False,
) -> GitDir | None:
    """The repository whose ``.git`` entry sits in `directory`; None when
    there is no entry and `directory` is not itself a git directory. With
    `owner` False git's ownership check is not made (`locate`).

    Membership's rule is read first (`gitfile_rule.reading_at`), unless
    `as_git`: where git would read a repository there that membership does
    not follow, this declines, and with `stable` (`signature`) so does a
    follow of a git directory kept apart that no record names `directory`
    for (`gitfile_rule.Entry.provisional`). Where the rule follows the
    entry, or reads none, the reading below is git's."""
    if not as_git:
        reading = gitfile_rule.reading_at(directory)
        if reading is not None and (
            reading.why is not None or (stable and reading.provisional)
        ):
            raise _Unsettled
    entry = os.path.join(directory, ".git")
    try:
        mode = os.stat(entry).st_mode
    except (FileNotFoundError, NotADirectoryError) as exc:
        if not path_missing(exc):
            raise  # a share that does not answer, as any other error (ENG-217)
        if _git_directory(directory) is not None:
            # A bare repository or the inside of a git directory: git
            # answers with no working tree.
            raise _Unsettled from None
        return None
    if stat.S_ISREG(mode):
        gitdir, common = _read_gitfile(entry, directory)
        if owner:
            _check_owner(entry, directory, gitdir)
        return GitDir(Path(gitdir), Path(common), Path(directory))
    found = _git_directory(entry)
    if found is None:
        # Git skips a .git that is not a git directory and goes on to
        # judge what lies above it, which is not settled here.
        raise _Unsettled
    if owner:
        _check_owner(directory, entry)
    return GitDir(Path(entry), Path(found), Path(directory))


def _ceiling_offset(path: str) -> int:
    """git's ``longest_ancestor_length`` over the ``GIT_CEILING_DIRECTORIES``
    entries as git canonicalises them: the length of the longest entry
    that is a strict ancestor of `path`, -1 when none is. Relative entries
    are dropped, and an empty entry leaves the entries after it
    unresolved."""
    raw = os.environ.get("GIT_CEILING_DIRECTORIES")
    if not raw or path == "/":
        return -1
    best = -1
    verbatim = False
    for entry in raw.split(os.pathsep):
        if not entry:
            verbatim = True
            continue
        if not os.path.isabs(entry):
            continue
        ceiling = entry if verbatim else _real(entry)
        length = len(ceiling) - 1 if ceiling.endswith("/") else len(ceiling)
        if (
            len(path) > length + 1
            and path[length] == "/"
            and path.startswith(ceiling[:length])
        ):
            best = max(best, length)
    return best


def _discover(start: Path, *, stable: bool = False) -> GitDir | None:
    """The walk of `find_gitdir`. Raises `_Unsettled` or OSError where it
    declines, returns None where git finds no repository. `stable` is
    `_probe`'s."""
    _check_environment()
    here = os.path.realpath(start)
    status = os.stat(here)
    if not stat.S_ISDIR(status.st_mode) or not os.access(here, os.X_OK):
        # Git cannot run from here at all.
        raise _Unsettled
    ceiling = _ceiling_offset(here)
    while True:
        found = _probe(here, stable=stable)
        if found is not None:
            return found
        parent = os.path.dirname(here)
        if parent == here:
            return None
        if (len(parent) if parent != "/" else 0) <= ceiling:
            return None
        if os.stat(parent).st_dev != status.st_dev:
            return None
        here = parent


def find_gitdir(start: Path) -> GitDir | None:
    """The repository git discovers from `start`, found by walking up from
    ``start.resolve()`` the way git does. None outside any repository and
    wherever the files do not settle the answer (the module docstring
    lists those cases), a ``.git`` entry membership refuses among them; a
    caller that needs the two apart asks git, as `origin` does only where
    no such entry stands in the way (`gitfile_rule.discovery_refusal`)."""
    try:
        return _discover(start)
    except (_Unsettled, OSError, ValueError):
        return None


def gitdir_at(root: Path) -> GitDir | None:
    """`find_gitdir` without the walk, for a caller that already knows
    the working tree's root: the origin capture's ``worktree_root``, which
    is ``git rev-parse --show-toplevel`` resolved. None when `root` holds
    no ``.git`` entry git would accept or one membership refuses, and
    wherever `find_gitdir` declines."""
    try:
        _check_environment()
        directory = os.path.realpath(root)
        if not stat.S_ISDIR(os.stat(directory).st_mode):
            return None
        return _probe(directory)
    except (_Unsettled, OSError, ValueError):
        return None


def _below(path: str, root: str) -> bool:
    """`path` lies strictly under `root`, both resolved paths, compared
    component by component as this platform compares names
    (``os.path.normcase``: case and either slash on Windows, unchanged
    elsewhere)."""
    inner = [os.path.normcase(part) for part in Path(path).parts]
    outer = [os.path.normcase(part) for part in Path(root).parts]
    return len(inner) > len(outer) and inner[: len(outer)] == outer


def _ceilings(here: str) -> list[str]:
    """The ``GIT_CEILING_DIRECTORIES`` entries that are strict ancestors of
    `here`, read as git's ``canonicalize_ceiling_entry`` reads them: a
    relative entry and one that does not resolve are dropped, and an empty
    entry leaves the entries after it as written. Separated by
    ``os.pathsep``, as git separates them on each platform."""
    raw = os.environ.get("GIT_CEILING_DIRECTORIES")
    if not raw:
        return []
    out: list[str] = []
    verbatim = False
    for entry in raw.split(os.pathsep):
        if not entry:
            verbatim = True
            continue
        if not os.path.isabs(entry):
            continue
        if verbatim:
            ceiling = entry
        else:
            try:
                ceiling = os.path.realpath(entry, strict=True)
            except OSError:
                continue
        if _below(here, ceiling):
            out.append(ceiling)
    return out


def locate(start: Path, *, walk: bool = True, as_git: bool = False) -> GitDir | None:
    """The files of the repository whose working tree holds `start`: the
    ``.git`` entry in `start` or, with `walk`, in the nearest directory
    above it that has one, read as `find_gitdir` reads it, for a caller
    that reads the repository's objects and refs and runs nothing it
    configures (design 3.6; the module docstring says why).

    A ``.git`` entry membership refuses reads as none (ENG-193), unless
    `as_git`: then every entry is read as git reads it, for a caller that
    asks what git itself does in `start` (the security audit's and the key
    export's question, whether a ``git add`` there writes into a
    repository's history, which a planted pointer answers yes).

    Unlike `find_gitdir` it answers off POSIX and for a repository another
    user owns, and the environment variables that move git's discovery
    name no other files here. The walk starts at ``realpath(start)`` and
    stops where git's does: at the filesystem's root, at a filesystem
    boundary, and below a ``GIT_CEILING_DIRECTORIES`` entry that is a
    strict ancestor of `start`, every comparison made between resolved
    paths in this platform's case (`_below`). So `worktree_root` is an
    ancestor of ``realpath(start)`` spelled as that resolution spells it:
    through every symbolic link, and on Windows in the long form and the
    case the filesystem stores, whatever short 8.3 name or case `start`
    came in. None outside any repository, at a bare repository or the
    inside of a git directory, at a ``.git`` entry git would skip or die
    on, and wherever a file cannot be read."""
    return _locate(start, walk=walk, as_git=as_git, stable=False)


def _locate(start: Path, *, walk: bool, as_git: bool, stable: bool) -> GitDir | None:
    """`locate`, `stable` as `_probe` reads it (`_located`)."""
    try:
        here = _real(os.fspath(start))
        status = os.stat(here)
        if not stat.S_ISDIR(status.st_mode):
            return None
        for directory in probed(here, status.st_dev):
            found = _probe(directory, owner=False, as_git=as_git, stable=stable)
            if found is not None or not walk:
                return found
        return None
    except (_Unsettled, OSError, ValueError):
        return None


def probed(here: str, device: int | None) -> Iterator[str]:
    """The directories git's discovery probes from `here`, a resolved
    directory, in order (``setup_git_directory_gently_1``), the walk
    `location_git._discover` takes too (ENG-232): `here`, then
    each parent up to the filesystem's root, stopping below a
    ``GIT_CEILING_DIRECTORIES`` entry that is a strict ancestor of `here`
    (`_ceilings`, compared in this platform's case, `_below`) and, where
    `device` is given, at a directory on another (a filesystem boundary).
    A stat that fails raises OSError."""
    ceilings = _ceilings(here)
    while True:
        yield here
        parent = os.path.dirname(here)
        if parent == here or any(not _below(parent, c) for c in ceilings):
            return
        if device is not None and _device(parent) != device:
            return
        here = parent


def _device(path: str) -> int:
    """The device `path` is on, as git's ``get_device_or_die`` reads it."""
    return os.stat(path).st_dev


def across_filesystems() -> bool | None:
    """git's ``git_env_bool("GIT_DISCOVERY_ACROSS_FILESYSTEM", 0)``, which
    its discovery reads before it walks: False where it is unset, else its
    value read as a config boolean (`gitconfig.git_bool`: ``0``,
    ``false``, ``no``, ``off`` and the empty value are false); None where
    git dies on the value, and so runs nothing."""
    raw = os.environ.get("GIT_DISCOVERY_ACROSS_FILESYSTEM")
    if raw is None:
        return False
    return gitconfig.git_bool(os.fsencode(raw))


def _across_filesystems() -> bool:
    """`across_filesystems`, True where git dies on the value, so the walk
    reaches as far as any git could."""
    value = across_filesystems()
    return True if value is None else value


def discovery_moved() -> bool:
    """Whether a variable that moves git's discovery (`_DISCOVERY_ENV`) is
    set: git may then read another repository than the one `locate`
    names."""
    return any(name in os.environ for name in _DISCOVERY_ENV)


def _entry_above(start: Path) -> bool:
    """Whether `start` or a directory above it holds a ``.git`` or a
    ``HEAD`` entry, up to the filesystem's root. A stat that fails for any
    reason but absence raises."""
    here = os.path.realpath(start)
    while True:
        for name in (".git", "HEAD"):
            try:
                os.lstat(os.path.join(here, name))
            except (FileNotFoundError, NotADirectoryError) as exc:
                if not path_missing(exc):
                    raise
                continue
            return True
        parent = os.path.dirname(here)
        if parent == here:
            return False
        here = parent


def entry_above(start: Path) -> bool:
    """Whether git's discovery from `start` passes a directory it would
    have stopped at as a repository but for what it may not read
    (`_stops_at`): a repository may stand there that neither these readers
    nor git reads, as behind an ``objects`` directory no one may search,
    so a history read there is unread, never not applicable (ENG-220's
    review, round F). The walk is git's (`probed`): from ``realpath
    (start)``, it stops below a ``GIT_CEILING_DIRECTORIES`` entry and at a
    filesystem boundary unless ``GIT_DISCOVERY_ACROSS_FILESYSTEM`` says to
    cross it (`_across_filesystems`), and it asks the filesystem for the
    names git asks for, so a name matches as it matches for git there: a
    ``HEAD`` alone, a ``HEAD`` directory, an empty ``.git`` directory
    count for nothing, nor does a lowercase ``head`` that is no ``HEAD``
    to git (round G). False where `start` is no directory, from which git
    runs nothing; True where a stat fails for any reason but absence."""
    try:
        here = os.path.realpath(start)
        try:
            status = os.stat(here)
        except OSError as exc:
            if path_missing(exc):
                return False
            raise
        if not stat.S_ISDIR(status.st_mode):
            return False
        device = None if _across_filesystems() else status.st_dev
        return any(_stops_at(directory) for directory in probed(here, device))
    except (OSError, ValueError):
        return True


def _stops_at(directory: str) -> bool:
    """Whether git's walk stops at `directory`, or would but for what it
    may not read (``setup_git_directory_gently_1``): at a ``.git`` that is
    a file, which git follows or dies on (a membership refusal is told
    apart by the caller, `gitfile_rule.discovery_refusal`); at a ``.git``
    that is a directory, or the directory itself, that is a git directory
    (`_would_be_git_directory`). Git's ``stat`` of ``.git`` follows a
    symbolic link. A stat that fails for any reason but absence raises."""
    dotgit = os.path.join(directory, ".git")
    try:
        found = os.stat(dotgit)
    except OSError as exc:
        if not path_missing(exc):
            raise
    else:
        if stat.S_ISREG(found.st_mode) or _would_be_git_directory(dotgit):
            return True
    return _would_be_git_directory(directory)


def _would_be_git_directory(candidate: str) -> bool:
    """git's ``is_git_directory`` of `candidate`, read past what git may
    not read: a ``HEAD`` git accepts (`_valid_headref`), or a regular one
    no one may read, and ``objects`` and ``refs`` in the common directory
    (`_git_common`), whether git may search them or not. Git passes over a
    candidate where it may not read one of them, and nothing reads the
    repository there. False where one of the three is absent or the HEAD
    is one git rejects, as git passes over that too; True where git would
    die or block reading it. A stat that fails for any reason but absence
    raises."""
    head = os.path.join(candidate, "HEAD")
    try:
        found = os.lstat(head)
    except OSError as exc:
        if path_missing(exc):
            return False
        raise
    try:
        if stat.S_ISREG(found.st_mode):
            try:
                content = _read(head, _HEADREF_READ)
            except OSError as exc:
                if path_missing(exc):
                    return False
                content = None
            if content is not None and not _headref_content(content):
                return False
        elif not _valid_headref(head):
            return False
        common, _ = _git_common(candidate)
    except _Unsettled:
        return True
    for name in ("objects", "refs"):
        try:
            os.stat(os.path.join(common, name))
        except OSError as exc:
            if path_missing(exc):
                return False
            raise
    return True


def _located(start: Path) -> GitDir | None:
    """The discovery `signature` makes with `owner` False: the repository
    `locate` finds, for where `_discover` declines for the platform or for
    another account's ownership alone. Declines under a variable that moves
    git's discovery, and where `locate` finds none while a ``.git`` or
    ``HEAD`` entry sits in `start` or above it (`_entry_above`), since git
    may find a repository there that `locate` does not read: above a
    ``.git`` it skips, or in a directory that is itself a git directory,
    or through a ``.git`` entry membership refuses. A follow `signature`
    does not keep (`_probe`'s `stable`) declines here too."""
    if discovery_moved():
        raise _Unsettled
    found = _locate(start, walk=True, as_git=False, stable=True)
    if found is None and _entry_above(start):
        raise _Unsettled
    return found


# ---------------------------------------------------------------------------
# Resolution
# ---------------------------------------------------------------------------


def head_bytes(gd: GitDir) -> bytes | None:
    """The raw content of the git directory's ``HEAD``: ``ref: <name>``
    and a newline on a branch, the hash and a newline when detached. None
    when it cannot be read, is larger than any ref file, or is a symbolic
    link, git's oldest HEAD format, whose content is the branch's hash
    rather than its name."""
    try:
        content = _read(os.path.join(gd.gitdir, "HEAD"), _REF_LIMIT, follow=False)
    except OSError:
        return None
    return content if len(content) <= _REF_LIMIT else None


def _valid_refname(name: bytes) -> bool:
    """git's ``check_refname_format`` for a name of two or more
    components: none empty, none starting with a dot or ending in
    ``.lock``, no ``..`` or ``@{``, no forbidden byte, no trailing dot."""
    if b".." in name or b"@{" in name or name.endswith(b"."):
        return False
    if any(byte in _BAD_REF_BYTES for byte in name):
        return False
    return all(
        part and not part.startswith(b".") and not part.endswith(b".lock")
        for part in name.split(b"/")
    )


def _parse(content: bytes) -> tuple[bytes | None, str | None]:
    """A ref file's content, trimmed the way ``files_read_raw_ref`` trims
    it: ``(name, None)`` for ``ref: <name>``, ``(None, hash)`` for a full
    hash. The name must lie under ``refs/`` and pass
    ``check_refname_format``, and the hash must be all there is; git
    accepts a few shapes beyond these (uppercase hex, text after the
    hash, a one-level target), which decline here."""
    text = content.rstrip(_SPACE)
    if text.startswith(b"ref:"):
        name = text[4:].lstrip(_SPACE)
        if name.startswith(b"refs/") and _valid_refname(name):
            return name, None
        raise _Unsettled
    if _FULL_HASH.fullmatch(text):
        return None, text.decode("ascii")
    raise _Unsettled


def _packed_shape(hex_digits: int) -> re.Pattern[bytes]:
    """A ``packed-refs`` file whose every line git reads (packed-backend.c's
    ``next_record``): the header first, if any, then records of a hash of
    `hex_digits` digits, a space and a name, each followed by at most one
    peeled ``^`` line of a hash as long. A name here holds no byte
    `_BAD_REF_BYTES` names, so no space, CR or other control character;
    `_BAD_NAME` reads the rest of ``check_refname_format``."""
    digest = rb"[0-9a-f]{%d}" % hex_digits
    name = rb"[^\x00-\x20\x7f~^:?*\[\\]+"
    return re.compile(
        rb"(?:# pack-refs with:[^\n]*\n)?(?:%s %s\n(?:\^%s\n)?)*"
        % (digest, name, digest)
    )


# The two object formats' files (`_packed`).
_PACKED_SHAPES = (_packed_shape(40), _packed_shape(64))
# What ``check_refname_format`` refuses in a name beyond its bytes: ``..``,
# ``@{``, an empty component, a component that starts with a dot or ends in
# ``.lock``, a trailing slash or dot. Read over the whole file, whose header
# and hashes hold none of these.
_BAD_NAME = re.compile(rb"\.\.|@\{|//|/\.| \.|/\n|\.lock(?:/|\n)|\.\n")
# A record's name, in a file `_PACKED_SHAPES` matched: neither the header
# nor a peeled line starts with a hex digit.
_PACKED_NAME = re.compile(rb"^[0-9a-f]+ ([^\n]+)$", re.MULTILINE)
_PACKED_HEADER = b"# pack-refs with:"


def _packed_in_order(data: bytes) -> bool:
    """Whether git's binary search (``find_reference_location``) finds
    every record of the ``packed-refs`` content `data`: always when its
    header does not claim ``sorted``, since git sorts such a file itself
    (``sort_snapshot``), and otherwise when the names rise byte by byte.
    Out of that order, the search can step past the ref asked for, which
    git then reads as missing where its line holds a hash."""
    if not data.startswith(_PACKED_HEADER):
        return True
    traits = data[len(_PACKED_HEADER) : data.index(b"\n")].split()
    if b"sorted" not in traits:
        return True
    names = _PACKED_NAME.findall(data)
    return all(low < high for low, high in pairwise(names))


# Whether each ``packed-refs`` content `_packed` met reads as git reads it
# (`_packed_verdict`), by the digest of its bytes, so a content met again
# (the file rewritten as it was, another clone's) is not checked again
# and no clock decides that it is unchanged. Measured (macOS, Python
# 3.11): the check reads every line,
# 110 to 150 ms for 100,000 refs (8 MB), where finding one name's line
# takes 2 ms and the digest 6; 0.2 ms for 200 refs. Bounded at
# `_PACKED_READS_CAP` contents, the least recently used dropped first.
_PACKED_READS: OrderedDict[bytes, bool] = OrderedDict()
_PACKED_READS_CAP = 64
_PACKED_READS_LOCK = threading.Lock()
# The verdict each ``packed-refs`` file `_packed` read was given, by its
# path, beside the file's `stamp` taken before the read, so a file read
# again with the same stamp and length is not digested again: the head
# readers run on every capture, and a branch held in a large file then
# costs its read and a stat, as before the check (the digest of 8 MB
# takes 6 ms). git rewrites the file through a lock file and a rename,
# which gives it a new inode and ctime; the stamp misses only a rewrite
# in place within one tick of the filesystem's clock that keeps the size
# and the inode number, as every `stamp` does. A file replaced between
# the stat and the read is kept under the older stamp, which the next
# stat does not match. Bounded at `_PACKED_READS_CAP` paths and locked
# with `_PACKED_READS`.
_PACKED_STAMPED: OrderedDict[str, tuple[Stamp, bool]] = OrderedDict()


def _packed_reads(
    data: bytes, path: str | None = None, stamped: Stamp | None = None
) -> bool:
    """Whether git reads the ``packed-refs`` content `data` as `_packed`
    does, line by line (`_packed_verdict`): from `_PACKED_STAMPED` where
    the file at `path` still has the `stamp` taken before `data` was read
    from it, `stamped`, and `data` its length; otherwise judged, and kept
    there under that stamp."""
    key = path if stamped is not None and len(data) == stamped[2] else None
    if key is not None:
        with _PACKED_READS_LOCK:
            known = _PACKED_STAMPED.get(key)
            if known is not None and known[0] == stamped:
                _PACKED_STAMPED.move_to_end(key)
                return known[1]
    reads = _packed_verdict(data)
    if key is not None and stamped is not None:
        with _PACKED_READS_LOCK:
            _PACKED_STAMPED[key] = (stamped, reads)
            _PACKED_STAMPED.move_to_end(key)
            while len(_PACKED_STAMPED) > _PACKED_READS_CAP:
                _PACKED_STAMPED.popitem(last=False)
    return reads


def _packed_verdict(data: bytes) -> bool:
    """Whether git reads the ``packed-refs`` content `data` as `_packed`
    does, line by line: every line of it (`_PACKED_SHAPES`, `_BAD_NAME`)
    and every record where it stands (`_packed_in_order`). Remembered by
    its digest (`_PACKED_READS`)."""
    digest = hashlib.blake2b(data, digest_size=16).digest()
    with _PACKED_READS_LOCK:
        known = _PACKED_READS.get(digest)
        if known is not None:
            _PACKED_READS.move_to_end(digest)
            return known
    reads = (
        any(shape.fullmatch(data) for shape in _PACKED_SHAPES)
        and _BAD_NAME.search(data) is None
        and _packed_in_order(data)
    )
    with _PACKED_READS_LOCK:
        _PACKED_READS[digest] = reads
        while len(_PACKED_READS) > _PACKED_READS_CAP:
            _PACKED_READS.popitem(last=False)
    return reads


def _packed(commondir: Path, name: bytes) -> str | None:
    """The hash ``packed-refs`` records for `name`, None when it records
    none. The header line and the peeled ``^`` lines never match. A file
    git would reject (a malformed header, a last line with no newline), a
    second entry for the name, and a file git does not read line by line
    (`_packed_reads`) decline, whichever name the odd line holds. git
    binary-searches a sorted file for the one ref it is asked for, so a
    line of any other shape kills it where the search meets that line
    (``unexpected line in packed-refs``) and hides the ref where the
    search steps past it, and which of the two depends on the file's
    layout; a walk of every ref dies on it. A file read for one name's
    line alone answered a head git cannot read: a CRLF file whose bad
    line named the branch (a text-mode write on Windows) read as one
    recording no branch, and the branch as unborn, where git died
    (Windows CI, run 42027942574). A record whose name
    ``check_refname_format`` refuses, which git reads as a broken ref,
    declines too (`_BAD_NAME`), as do records out of the order the
    header claims and hashes of both lengths."""
    path = os.path.join(commondir, "packed-refs")
    try:
        # Stamped before the read, so a stamp kept beside a verdict is
        # never newer than the bytes judged (`_PACKED_STAMPED`).
        stamped = stamp(path)
        data = _read(path, _PACKED_LIMIT)
    except FileNotFoundError as exc:
        if not path_missing(exc):
            raise
        return None
    if not data:
        return None
    header = data.startswith(b"#")
    if (
        len(data) > _PACKED_LIMIT
        or not data.endswith(b"\n")
        or (header and not data.startswith(b"# pack-refs with:"))
        or not _packed_reads(data, path, stamped)
    ):
        raise _Unsettled
    # A ref name holds no space and no newline, so the name between the
    # record's single space and its newline is matched whole.
    needle = b" " + name + b"\n"
    found: str | None = None
    at = data.find(needle)
    while at >= 0:
        start = data.rfind(b"\n", 0, at) + 1
        if not (header and start == 0):
            value = data[start:at]
            if found is not None or not _FULL_HASH.fullmatch(value):
                raise _Unsettled
            found = value.decode("ascii")
        at = data.find(needle, at + 1)
    return found


def _lookup(gd: GitDir, name: bytes) -> tuple[bytes | None, str | None]:
    """What the ref `name` holds: ``(target, None)`` when it is symbolic,
    ``(None, hash)`` when it is direct, ``(None, None)`` when it does not
    exist. The loose file wins over a ``packed-refs`` line, as in
    ``files_read_raw_ref``; a per-worktree ref with no loose file declines,
    since git would go on to look in the shared ``packed-refs``."""
    per_worktree = name.startswith(_PER_WORKTREE)
    base = gd.gitdir if per_worktree else gd.commondir
    try:
        content = _read(os.fsencode(base) + b"/" + name, _REF_LIMIT, follow=False)
    except (FileNotFoundError, IsADirectoryError) as exc:
        # No loose file, or a directory where it would be: git reads the
        # packed store next. A share that does not answer is no answer.
        if isinstance(exc, FileNotFoundError) and not path_missing(exc):
            raise
        if per_worktree:
            raise _Unsettled from None
        return None, _packed(gd.commondir, name)
    if len(content) > _REF_LIMIT:
        raise _Unsettled
    return _parse(content)


def _resolve(gd: GitDir) -> tuple[bytes | None, str | None]:
    """HEAD followed to the end of its chain: ``(name, hash)`` on a
    branch, ``(name, None)`` when the ref it ends at does not exist (an
    unborn branch), ``(None, hash)`` when detached."""
    head = head_bytes(gd)
    if head is None:
        raise _Unsettled
    name, sha = _parse(head)
    reads = 1
    while name is not None:
        if reads == _MAX_READS:
            raise _Unsettled
        reads += 1
        target, sha = _lookup(gd, name)
        if target is None:
            return name, sha
        name = target
    return None, sha


def head_unborn(gd: GitDir) -> bool | None:
    """Whether HEAD names a branch with no commit, as the files read it:
    True where the ref HEAD's chain ends at has neither a loose file nor a
    ``packed-refs`` line; False where HEAD is detached, or where a ref the
    chain reads exists, whatever it holds: a loose file of a shape `_parse`
    refuses (garbage, NULs, nothing) is a ref git cannot read, not one that
    is missing (ENG-220's review, round F). None wherever the files do not
    settle it: a HEAD `head_bytes` does not read or `_parse` refuses (a
    reftable repository's ``ref: refs/heads/.invalid`` among them), a chain
    past git's depth, a per-worktree ref with no loose file, a
    ``packed-refs`` `_packed` refuses that holds no line naming the ref
    (`packed_names`), and any OSError. A refused file that does hold one
    reads the ref as existing, as a loose file of garbage does: git's
    search for the ref in such a file can step past its line, and git
    then reads the branch as missing (``unknown revision HEAD``, ``git
    show-ref --exists`` exiting 2) where the line stands for it, so the
    plumbing read an unborn branch, a history that does not apply and a
    memory ``fresh`` (ENG-220's final review, finding 1)."""
    head = head_bytes(gd)
    if head is None:
        return None
    try:
        name, _ = _parse(head)
        reads = 1
        while name is not None:
            if reads == _MAX_READS:
                return None
            reads += 1
            try:
                target, sha = _lookup(gd, name)
            except _Unsettled:
                if _loose_ref(gd, name) or packed_names(gd, name):
                    return False
                return None
            if target is None:
                return sha is None
            name = target
        return False
    except (_Unsettled, OSError, ValueError):
        return None


def packed_names(gd: GitDir, name: str | bytes) -> bool:
    """Whether the common directory's ``packed-refs`` holds a line naming
    the ref `name`: the name after a space at the line's end, whatever
    the text before that space, a CR allowed before the newline. Such a
    line stands for the ref whether or not git reads it, so a branch it
    names is no unborn one (`head_unborn`, `origin_dates`). False where
    the file is missing or cannot be read; past `_PACKED_LIMIT` the bytes
    read are searched."""
    raw = os.fsencode(name) if isinstance(name, str) else name
    try:
        data = _read(os.path.join(gd.commondir, "packed-refs"), _PACKED_LIMIT)
    except (OSError, ValueError):
        return False
    line = re.compile(rb"^[^\n]* %s\r?$" % re.escape(raw), re.MULTILINE)
    return line.search(data) is not None


def _loose_ref(gd: GitDir, name: bytes) -> bool:
    """Whether a loose file stands for the ref `name`, whatever it holds;
    a directory there is none, as `_lookup` reads it."""
    base = gd.gitdir if name.startswith(_PER_WORKTREE) else gd.commondir
    try:
        status = os.lstat(os.fsencode(base) + b"/" + name)
    except (OSError, ValueError):
        return False
    return not stat.S_ISDIR(status.st_mode)


def head_sha(gd: GitDir) -> str | None:
    """HEAD resolved to a full lowercase hash: the commit ``git rev-parse
    --verify HEAD^{commit}`` prints. None on an unborn branch or a missing
    ref, past git's chain depth, when HEAD ends at a ref outside
    ``refs/heads/`` (git would peel a tag object there), on any content of
    a shape the module docstring does not admit, and on any OSError."""
    try:
        name, sha = _resolve(gd)
    except (_Unsettled, OSError, ValueError):
        return None
    if name is not None and not name.startswith(b"refs/heads/"):
        return None
    return sha


#: Tag objects `head_commit` peels through before it gives up, as git's
#: ``peel_object`` follows a chain of tags.
_PEEL_DEPTH = 8


def head_commit(gd: GitDir) -> str | None:
    """The commit ``git rev-parse --verify HEAD^{commit}`` prints, read
    from the files: `head_sha` where it answers, and where HEAD ends at a
    ref outside ``refs/heads/`` (whose hash may name a tag object) the
    object that hash names peeled through `gitobjects.ObjectReader`: a
    commit is the answer, a tag is followed to its ``object``, anything
    else, an object the reader cannot read, or a chain past
    `_PEEL_DEPTH` declines (design 3.1, 8.7). Discovery declines on every
    platform but POSIX as before (`find_gitdir`); this reads only the
    git directory it is given."""
    sha = head_sha(gd)
    if sha is not None:
        return sha
    try:
        name, target = _resolve(gd)
    except (_Unsettled, OSError, ValueError):
        return None
    if name is None or target is None:
        return None
    from .gitobjects import ObjectReader

    reader = ObjectReader(gd.commondir)
    for _ in range(_PEEL_DEPTH):
        found = reader.read(target)
        if found is None:
            return None
        kind, body = found
        if kind == "commit":
            return target
        if kind != "tag" or not body.startswith(b"object "):
            return None
        line = body.split(b"\n", 1)[0][len(b"object ") :].strip()
        if not _FULL_HASH.fullmatch(line):
            return None
        target = line.decode("ascii")
    return None


def head_ref(gd: GitDir) -> str | None:
    """The ref HEAD names, followed to the end of its chain, as ``git
    symbolic-ref HEAD`` prints it: ``refs/heads/main`` on a branch, born
    or unborn. None when HEAD is detached and wherever the files do not
    settle the name."""
    try:
        name, _ = _resolve(gd)
        return None if name is None else name.decode("utf-8")
    except (_Unsettled, OSError, ValueError):
        return None


# ---------------------------------------------------------------------------
# Signature
# ---------------------------------------------------------------------------


def _ref_stamps(gd: GitDir, head: bytes) -> tuple[Stamp | None, ...]:
    """The `stamp` of each loose ref file the chain from HEAD reads, in
    order: none when HEAD is detached, one for the branch HEAD names (None
    while the branch has no loose file and lives in ``packed-refs`` only),
    and one more for each symbolic ref the chain passes through, as
    `_resolve` follows it. A chain past git's depth, content of a shape
    `_parse` refuses, and a ref file that is neither a regular file nor a
    directory decline."""
    name, _ = _parse(head)
    stamps: list[Stamp | None] = []
    reads = 1
    while name is not None:
        if reads == _MAX_READS:
            raise _Unsettled
        reads += 1
        base = gd.gitdir if name.startswith(_PER_WORKTREE) else gd.commondir
        path = os.fsencode(base) + b"/" + name
        found = stamp(path, follow=False)
        stamps.append(found)
        if found is None or stat.S_ISDIR(found[4]):
            # No loose file, or a directory where it would be: git reads
            # packed-refs next, whose stamp the signature carries.
            break
        if not stat.S_ISREG(found[4]):
            raise _Unsettled
        content = _read(path, _REF_LIMIT, follow=False)
        if len(content) > _REF_LIMIT:
            raise _Unsettled
        name, _ = _parse(content)
    return tuple(stamps)


def signature(start: Path, *, owner: bool = True) -> Signature:
    """A cheap change detector for the origin cache and for the commit-drift
    memo's check at the end of a search: equal across calls while nothing it
    covers has changed, different once something has.

    ``(gitdir, head, config, head_file, refs, packed_refs, GIT_DIR,
    GIT_WORK_TREE, GIT_CEILING_DIRECTORIES)``: the git directory the walk
    from `start` reaches, as a string, or None outside any repository; the
    raw bytes of its HEAD, which name the branch; the `stamp` of the common
    directory's ``config``, which holds the remotes and ``core.worktree``,
    or None when there is no such file; the stamp of HEAD itself; the stamps
    of the loose ref files the chain from HEAD reads (`_ref_stamps`); the
    stamp of ``packed-refs``, or None; and the three environment variables
    that move discovery. The walk, a read of HEAD and of each loose ref its
    chain names, and a stat of each file; it never raises.

    Git writes HEAD, a loose ref and ``packed-refs`` through a lock file and
    a rename, so a head moved to another commit and back (a branch switched
    and switched back, a branch reset and reset back, whether its ref is
    loose or packed) leaves the file it rewrote with a new inode and ctime:
    the signature read before the move differs from the one read after the
    return, though HEAD's bytes and the commit HEAD names are what they
    were. Two reads agree across such a move only where every write fell
    within one tick of the filesystem's clock and each rename reused the
    inode number the file had before.

    Where the files do not settle what git would find (every case
    `find_gitdir` declines, a ``.git`` entry membership refuses among them,
    a follow of a git directory kept apart that no record names the folder
    for, whose record membership's next capture may make for another
    folder, a HEAD `head_sha` cannot parse, such as a reftable
    repository's ``ref: refs/heads/.invalid``, and a ref file the chain
    from HEAD cannot read), the first slot is a new marker that
    equals nothing else, so the signature matches no stored one and the
    caller asks git every time. A None there would make each such call
    equal to the last, however the repository moved. A cache therefore
    compares the signature it stored beside a value with the current one;
    used as part of a key, an undetermined signature would add an entry on
    every call.

    It does not see configuration outside the repository's own config file
    (the global and system files, ``include.path`` targets,
    ``config.worktree``), refs other than the ones HEAD's chain reads (a tag
    named like the checked-out branch turns ``git symbolic-ref --short
    HEAD`` from ``main`` into ``heads/main`` and leaves the signature as it
    was), or a rewrite of ``config`` in place at the same size within one
    tick of the filesystem's clock.

    With `owner` False the repository is the one `locate` finds
    (`_located`), on every platform and whoever owns it, for a cache kept
    on git's own answer where discovery here declines for the platform or
    the owner alone (the origin capture, ENG-180); the slots, the parser
    and every other decline are the same. The stamps hold on Windows as on
    POSIX: git writes HEAD, a ref, ``packed-refs`` and its config through a
    lock file and a rename, which there gives the file a new file index and
    mtime (NTFS may carry the replaced file's creation time over, so the
    index and the mtime are what move). What it does not see beyond the
    above is git's ownership check: a value kept on git's answer in another
    account's repository (``safe.directory`` names it) stands after
    ``safe.directory`` stops naming it, as it does after any other change
    to the global configuration.
    """
    env = (
        os.environ.get("GIT_DIR"),
        os.environ.get("GIT_WORK_TREE"),
        os.environ.get("GIT_CEILING_DIRECTORIES"),
    )
    try:
        gd = _discover(start, stable=True) if owner else _located(start)
        if gd is None:
            return (None, None, None, None, None, None, *env)
        head = head_bytes(gd)
        if head is None:
            raise _Unsettled
        refs = _ref_stamps(gd, head)
        head_file = stamp(os.path.join(gd.gitdir, "HEAD"), follow=False)
        config = stamp(os.path.join(gd.commondir, "config"))
        packed = stamp(os.path.join(gd.commondir, "packed-refs"))
    except (_Unsettled, OSError, ValueError):
        return (_Undetermined(), None, None, None, None, None, *env)
    return (str(gd.gitdir), head, config, head_file, refs, packed, *env)
