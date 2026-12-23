"""Whether a path was in a checkout's tree at a commit HEAD descends from.

`verify_anchoring` asks this of one shape only: a body citation whose file
is absent and whose folder is absent too. The absent folder leaves two
readings: the folder was deleted or renamed with the file in it, or the
citation was written relative to some folder below the root and never named
a file there. The disk cannot tell them apart. The repository can: a path
the checkout's own history held was a file of the project.

The commits asked are HEAD and the commits it descends from, nearest first
and through every parent, `WALK_LIMIT` of them in all. A commit that is only
on another branch is not one: a folder that branch holds was never deleted
here, whatever the checkout stood on in between, so HEAD's reflog is not
asked. A clone, a new worktree and a branch cut after the deletion descend
from it and read the same. A deletion further back than that is
not seen, nor one behind the newest `_ENTRY_LIMIT` entries of a folder above
it that holds very many.

Everything is read from the repository's files (`gitobjects.ObjectReader`):
no git process runs. A HEAD that names no commit the files give, a commit or
tree the reader cannot read (a shallow or partial clone's), and any failed
read count as holding nothing: the caller then keeps its older reading, that
the citation names nothing here.
"""

from __future__ import annotations

import os
import struct
import threading
from collections import OrderedDict, deque
from collections.abc import Iterable, Sequence

from . import _caches
from .githead import GitDir, Stamp, head_sha, stamp
from .gitobjects import ObjectReader

__all__ = ["WALK_LIMIT", "in_past_head"]

#: At most this many commits are read, HEAD the first.
WALK_LIMIT = 512
#: The trees of one folder are read until they gave this many entries; the
#: older ones are left. It bounds the work a very large flat folder makes,
#: which a commit to any of its files writes again whole.
_ENTRY_LIMIT = 1 << 17

#: What a failed read raises: the files' own errors, and what a damaged pack
#: ends the object reader in. Nothing is known of the path then, and one
#: citation does not end the read it is part of.
_UNREAD = (OSError, ValueError, LookupError, OverflowError, struct.error)

#: What one folder held over the commits read: each name, with the distinct
#: trees it had there, newest first (none where it was a file throughout).
_Folder = dict[bytes, tuple[str, ...]]

# The folders read, by the names down to each (the root's are none), for a
# repository and the commit HEAD named. A commit's history does not change,
# but which of it is here does: the stamps are those of the repository's
# ``shallow`` file and pack folder, which a fetch of the missing part moves.
# Bounded, and registered with `_caches`.
_FOLDERS_CAP = 4
_Key = tuple[str, str, Stamp | None, Stamp | None]
_FOLDERS: OrderedDict[_Key, dict[tuple[bytes, ...], _Folder]] = OrderedDict()
_FOLDERS_LOCK = threading.Lock()


@_caches.register
def _clear_folders() -> None:
    with _FOLDERS_LOCK:
        _FOLDERS.clear()


def _root_trees(reader: ObjectReader, head: str, limit: int) -> list[str]:
    """The distinct root trees of `head` and the commits it descends from,
    breadth first through every parent, over at most `limit` commits."""
    trees: dict[str, None] = {}
    seen = {head}
    todo = deque([head])
    for _ in range(limit):
        if not todo:
            break
        commit = reader.commit(todo.popleft())
        if commit is None:
            continue
        trees[commit.tree] = None
        for parent in commit.parents:
            if parent not in seen:
                seen.add(parent)
                todo.append(parent)
    return list(trees)


def _folder(reader: ObjectReader, trees: Iterable[str], entries: int) -> _Folder:
    """What the folder whose trees are `trees` held, read in their order
    until `entries` entries were met."""
    held: dict[bytes, dict[str, None]] = {}
    for sha in trees:
        if entries <= 0:
            break
        listed = reader.tree(sha) or ()
        entries -= len(listed)
        for entry in listed:
            below = held.setdefault(entry.name, {})
            if entry.mode & 0o170000 == 0o040000:
                below[entry.sha] = None
    return {name: tuple(below) for name, below in held.items()}


def in_past_head(found: GitDir, parts: Sequence[bytes]) -> bool:
    """Whether the path of `parts`, below the working tree's root, was in
    the tree of HEAD or of one of the commits read behind it."""
    if not parts:
        return False
    try:
        head = head_sha(found)
        if head is None:
            return False
        key = (
            os.fspath(found.commondir),
            head,
            stamp(found.commondir / "shallow"),
            stamp(found.commondir / "objects" / "pack"),
        )
        with _FOLDERS_LOCK:
            folders = _FOLDERS.setdefault(key, {})
            _FOLDERS.move_to_end(key)
            while len(_FOLDERS) > _FOLDERS_CAP:
                _FOLDERS.popitem(last=False)
        reader = ObjectReader(found.commondir)
        trees: Iterable[str] | None = None
        for depth, part in enumerate(parts):
            above = tuple(parts[:depth])
            folder = folders.get(above)
            if folder is None:
                if trees is None:
                    trees = _root_trees(reader, head, WALK_LIMIT)
                folder = _folder(reader, trees, _ENTRY_LIMIT)
                folders[above] = folder
            if part not in folder:
                return False
            trees = folder[part]
        return True
    except _UNREAD:
        return False
