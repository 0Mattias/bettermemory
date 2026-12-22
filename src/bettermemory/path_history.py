"""Whether a path was in a checkout's tree at a commit HEAD has been on.

`verify_anchoring` asks this of one shape only: a body citation whose file
is absent and whose folder is absent too. The absent folder leaves two
readings: the folder was deleted or renamed with the file in it, or the
citation was written relative to some folder below the root and never named
a file there. The disk cannot tell them apart. The repository can: a path
the checkout's tree held was a file of the project.

The commits asked are those of HEAD's own reflog (``logs/HEAD`` in the
worktree's git directory), which records each commit the checkout stood on,
so a deletion that was committed, pulled or merged is one or more entries
back from the newest. Not every entry is read: the newest `_DENSE` are, then
the entries at each power of two behind them, then the oldest. A file that
was in the tree over a run of entries is found when the run reaches back
twice as far as it starts, and the count of commits read grows with the
logarithm of the log's length.

Everything is read from the repository's files (`gitobjects.ObjectReader`):
no git process runs. A repository without a reflog, a commit or tree the
reader cannot read, and any failed read answer False: the caller then keeps
its older reading, that the citation names nothing here.
"""

from __future__ import annotations

import os
import struct
import threading
from collections import OrderedDict
from collections.abc import Sequence
from pathlib import Path

from . import _caches
from .githead import GitDir, Stamp, stamp
from .gitobjects import ObjectReader

__all__ = ["in_past_head", "probe_positions"]

#: The newest entries of the reflog that are all read.
_DENSE = 8
#: At most this many bytes of a reflog are read, from its end.
_LOG_TAIL_BYTES = 1 << 20
_HEX = b"0123456789abcdef"

#: What a failed read raises: the files' own errors, and what a damaged pack
#: ends the object reader in. Nothing is known of the path then, and one
#: citation does not end the read it is part of.
_UNREAD = (OSError, ValueError, LookupError, OverflowError, struct.error)

#: A root tree by entry name: the entry's object name.
_Root = dict[bytes, str]

# The root trees of the commits read, per reflog and its stamp: every
# citation of a request that names a folder no root tree held is answered
# from here with no object read. Bounded, and registered with `_caches`.
_ROOTS_CAP = 4
_ROOTS: OrderedDict[str, tuple[Stamp, tuple[_Root, ...]]] = OrderedDict()
_ROOTS_LOCK = threading.Lock()


@_caches.register
def _clear_roots() -> None:
    with _ROOTS_LOCK:
        _ROOTS.clear()


def probe_positions(count: int) -> list[int]:
    """The entries read of a log of `count`, 0 the newest: the first
    `_DENSE`, each power of two after them, and the last."""
    positions = list(range(min(count, _DENSE)))
    step = _DENSE
    while step < count:
        positions.append(step)
        step *= 2
    if count and positions[-1] != count - 1:
        positions.append(count - 1)
    return positions


def _is_name(word: bytes) -> bool:
    """Whether `word` is an object name, SHA-1's or SHA-256's."""
    return 40 <= len(word) <= 64 and not word.strip(_HEX)


def _heads(log: bytes) -> list[str]:
    """The commits a reflog names, newest first: each line's new name, then
    the oldest line's old name. A name repeated in a row counts once, and
    the all-zero name (no commit) is left out."""
    names: list[bytes] = []
    for line in log.split(b"\n"):
        words = line.split(b" ", 2)
        if len(words) < 3 or not (_is_name(words[0]) and _is_name(words[1])):
            continue
        if not names:
            names.append(words[0])
        if names[-1] != words[1]:
            names.append(words[1])
    return [name.decode("ascii") for name in reversed(names) if name.strip(b"0")]


def _read_tail(path: Path) -> bytes:
    """The last `_LOG_TAIL_BYTES` of the file, from a line's start."""
    with open(path, "rb") as fh:
        size = fh.seek(0, os.SEEK_END)
        start = max(0, size - _LOG_TAIL_BYTES)
        fh.seek(start)
        data = fh.read(_LOG_TAIL_BYTES)
    return data.partition(b"\n")[2] if start else data


def _roots(found: GitDir, reader: ObjectReader) -> tuple[_Root, ...]:
    """The root trees of the commits `probe_positions` picks, each distinct
    tree once, newest first."""
    path = found.gitdir / "logs" / "HEAD"
    key = os.fspath(path)
    current = stamp(path)
    if current is None:
        return ()
    with _ROOTS_LOCK:
        held = _ROOTS.get(key)
        if held is not None and held[0] == current:
            _ROOTS.move_to_end(key)
            return held[1]
    heads = _heads(_read_tail(path))
    trees: dict[str, _Root] = {}
    for at in probe_positions(len(heads)):
        commit = reader.commit(heads[at])
        if commit is None or commit.tree in trees:
            continue
        entries = reader.tree(commit.tree)
        if entries is not None:
            trees[commit.tree] = {entry.name: entry.sha for entry in entries}
    roots = tuple(trees.values())
    if stamp(path) == current:
        with _ROOTS_LOCK:
            _ROOTS[key] = (current, roots)
            _ROOTS.move_to_end(key)
            while len(_ROOTS) > _ROOTS_CAP:
                _ROOTS.popitem(last=False)
    return roots


def in_past_head(found: GitDir, parts: Sequence[bytes]) -> bool:
    """Whether the path of `parts`, below the working tree's root, was in
    the tree of one of the commits read of HEAD's reflog."""
    if not parts:
        return False
    try:
        reader = ObjectReader(found.commondir)
        below = {root[parts[0]] for root in _roots(found, reader) if parts[0] in root}
        for part in parts[1:]:
            held: set[str] = set()
            for sha in below:
                for entry in reader.tree(sha) or ():
                    if entry.name == part:
                        held.add(entry.sha)
            below = held
        return bool(below)
    except _UNREAD:
        return False
