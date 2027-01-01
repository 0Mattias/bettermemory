"""Does the store's file hold text where no row is?

SQLite overwrites what a delete frees (``PRAGMA secure_delete``), but not the
copies it can leave in the unused part of a page when it moves rows between
pages. One of those can hold every word of a memory forgotten later. To
rewrite the whole file after each forget (``VACUUM``) is certain and keeps
every other writer out for as long as it takes, seconds in a large store,
and almost never is there a copy. So `store_residue` looks first: `trees_with_text`
reads the file, page by page, and names the tables and indexes with text in
the unused part of one of their pages.

What a page can hold beside its rows, by the SQLite file format:

* the gap between the list of its cells and the first of them, and the
  blocks that deleted cells left between the others. A list that got shorter
  leaves its numbers in the gap, two bytes each and all below the page size,
  so no letter is the first byte of one. `_WORDS` tells them from text;
* the rest of the last page of a row too long for one page;
* the pages of the freelist.

An earlier build freed pages without clearing them. A `thorough` look reads
the last two as well, for the first forget of a store such a build wrote.

The file is read as it stands, so the caller sees to it that nothing of the
store is in the write-ahead log and nobody writes to the file meanwhile
(`store_residue._look`).
"""

from __future__ import annotations

import os
import struct
import sys
import threading
from collections.abc import Callable, Iterator, Sequence
from pathlib import Path

#: How many bytes one read of the walk over the file takes.
_CHUNK = 1 << 20

_TABLE_LEAF, _TABLE_INNER = 13, 5
_INDEX_LEAF, _INDEX_INNER = 10, 2
_KINDS = frozenset({_TABLE_LEAF, _TABLE_INNER, _INDEX_LEAF, _INDEX_INNER})

#: What each byte is for the question whether some text stands there: a
#: letter, or part of one that is not ASCII, reads as ``w``.
_WORDS = bytes(ord("w") if b >= 0x20 and b != 0x7F else 0 for b in range(256))
#: The same for a page of row numbers, whose bytes over 0x7F are numbers.
_LETTERS = bytes(ord("w") if 0x20 <= b < 0x7F else 0 for b in range(256))
_WORD = b"wwww"

#: What a copy of a key is spelled with in the log's indexes by MAC and by
#: time. A forget leaves both in the log, and these are the indexes with the
#: most splits.
_NUMBERS = frozenset({"log_by_mac", "log_by_ts"})
_NO_NUMBER = bytes(
    0 if chr(b) in "0123456789abcdef-+:.TZ" else w for b, w in enumerate(_WORDS)
)

#: What `trees_with_text` calls a page that belongs to no tree.
FREE = ""

Read = Callable[[int, int], bytes]


class _Kept:
    """Descriptors on store files, one for each file and never closed.

    Closing any descriptor on a file drops every POSIX lock the process holds
    on it, those of its SQLite connections among them, and another process
    could then delete the write-ahead log under them. So the first stays open
    for as long as the process runs. Windows has no such rule, and there an
    open file could not be replaced."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._open: dict[tuple[int, int], int] = {}

    def at(self, path: Path) -> int:
        with self._lock:
            found = os.stat(path)
            held = self._open.get((found.st_dev, found.st_ino))
            if held is not None:
                return held
            fd = os.open(path, os.O_RDONLY)
            opened = os.fstat(fd)
            # Kept whatever it turned out to be: it cannot be closed any more.
            return self._open.setdefault((opened.st_dev, opened.st_ino), fd)


_kept = _Kept()


def trees_with_text(
    path: Path, roots: Sequence[tuple[str, int]], *, thorough: bool = False
) -> set[str] | None:
    """The names among `roots` (each table and index with its root page)
    that have text in the unused part of a page, `FREE` for a page of none.
    None where the file is not laid out as a store is, and nothing can be
    said."""
    if sys.platform == "win32":
        with path.open("rb", buffering=0) as file:

            def read(offset: int, size: int) -> bytes:
                file.seek(offset)
                return file.read(size)

            return _trees_with_text(read, roots, thorough)
    fd = _kept.at(path)
    return _trees_with_text(lambda at, size: os.pread(fd, size, at), roots, thorough)


def _trees_with_text(
    read: Read, roots: Sequence[tuple[str, int]], thorough: bool
) -> set[str] | None:
    head = read(0, 100)
    if len(head) < 100 or head[:16] != b"SQLite format 3\0":
        return None
    page_size = int.from_bytes(head[16:18], "big")
    count, trunk = struct.unpack(">II", head[28:36])
    # A larger page has numbers in its list that read as letters, and the
    # others hold what this does not know.
    if page_size not in (4096, 8192) or head[20] or any(head[52:56]):
        return None
    pages = _Pages(read, page_size, count)
    unused: dict[int, bytes] = {}
    for number, page in pages:
        text = _unused(page, 100 if number == 1 else 0)
        if text:
            unused[number] = text
        if thorough and _has_long_tail(pages, page, 100 if number == 1 else 0):
            unused[number] = _WORD
    out = {FREE} if pages.free_with_text(trunk) else set()
    if unused:
        owners = pages.owners([*roots, ("sqlite_schema", 1)])
        for number, text in unused.items():
            name = owners.get(number, FREE)
            if name in _NUMBERS and _WORD not in text.translate(_NO_NUMBER):
                continue
            out.add(name)
    return out


def _unused(page: bytes, start: int) -> bytes:
    """The unused parts of a tree's page that hold text, joined; nothing for
    a page that is none's."""
    kind = page[start]
    if kind not in _KINDS:
        return b""
    cells = page[start + 3] << 8 | page[start + 4]
    first = page[start + 5] << 8 | page[start + 6]
    listed = start + (8 if kind > _TABLE_INNER else 12) + 2 * cells
    parts = [page[listed:first]]
    block = page[start + 1] << 8 | page[start + 2]
    while block:
        following, size = struct.unpack_from(">HH", page, block)
        parts.append(page[block + 4 : block + size])
        # In order of place, or the page is damaged.
        block = following if following > block else 0
    words = _LETTERS if kind == _TABLE_INNER else _WORDS
    return b"\0".join(
        part
        for part in parts
        if part.count(0) != len(part) and _WORD in part.translate(words)
    )


def _number(page: bytes, at: int) -> tuple[int, int]:
    """SQLite's number of one to nine bytes at `at`, and where it ends."""
    value = 0
    for step in range(8):
        byte = page[at + step]
        value = value << 7 | byte & 0x7F
        if byte < 0x80:
            return value, at + step + 1
    return value << 8 | page[at + 8], at + 9


def _has_long_tail(pages: _Pages, page: bytes, start: int) -> bool:
    """Does a row of this page that goes on elsewhere leave something behind
    its end, in the last page it takes?"""
    kind = page[start]
    if kind not in (_TABLE_LEAF, _INDEX_LEAF, _INDEX_INNER):
        return False
    size = len(page)
    held = (size - 12) * 64 // 255 - 23 if kind != _TABLE_LEAF else size - 35
    least = (size - 12) * 32 // 255 - 23
    # The first byte of any number above `held`.
    begins = 0x80 | min(held >> 7, 0x7F)
    cells = page[start + 3] << 8 | page[start + 4]
    skip = 4 if kind == _INDEX_INNER else 0
    listed = start + (12 if skip else 8)
    for at in struct.unpack_from(f">{cells}H", page, listed):
        at += skip
        if page[at] < begins:
            continue
        length, at = _number(page, at)
        if length <= held:
            continue
        if kind == _TABLE_LEAF:
            at = _number(page, at)[1]
        here = least + (length - least) % (size - 4)
        if here > held:
            here = least
        left = length - here
        following = int.from_bytes(page[at + here : at + here + 4], "big")
        while left > size - 4 and following:
            following = int.from_bytes(pages.at(following)[:4], "big")
            left -= size - 4
        if any(pages.at(following)[4 + left :]):
            return True
    return False


class _Pages:
    """The pages of the file, `count` of them by its header."""

    def __init__(self, read: Read, size: int, count: int) -> None:
        self._read = read
        self._size = size
        self._count = count

    def at(self, number: int) -> bytes:
        page = self._read((number - 1) * self._size, self._size)
        if number < 1 or len(page) != self._size:
            raise ValueError(f"the store has no page {number}")
        return page

    def __iter__(self) -> Iterator[tuple[int, bytes]]:
        size, number = self._size, 0
        while number < self._count:
            chunk = self._read(number * size, _CHUNK)
            if len(chunk) < size:
                raise ValueError(f"the store ends before page {number + 1}")
            for start in range(0, len(chunk) - size + 1, size):
                number += 1
                yield number, chunk[start : start + size]

    def free_with_text(self, trunk: int) -> bool:
        """Does a page of the freelist, whose first one is `trunk`, hold more
        than that list? What this build frees it clears. A list that got
        shorter leaves its numbers behind, four bytes each, which begin with
        a zero in a file of less than 128 GB."""
        seen = 0
        while trunk and seen <= self._count:
            page = self.at(trunk)
            following, listed = struct.unpack_from(">II", page)
            leaves = struct.unpack_from(f">{listed}I", page, 8)
            if _WORD in page[8 + 4 * listed :].translate(_WORDS):
                return True
            if any(any(self.at(number)) for number in leaves):
                return True
            seen += 1 + listed
            trunk = following
        return False

    def owners(self, roots: Sequence[tuple[str, int]]) -> dict[int, str]:
        """Which tree each page is of. All leaves of a tree are as deep as
        each other, so only the first of a page's children is read to know
        whether they are."""
        out: dict[int, str] = {}
        for name, root in roots:
            left = [root]
            while left:
                number = left.pop()
                out[number] = name
                page = self.at(number)
                start = 100 if number == 1 else 0
                if page[start] not in (_TABLE_INNER, _INDEX_INNER):
                    continue
                cells = page[start + 3] << 8 | page[start + 4]
                children = [
                    int.from_bytes(page[at : at + 4], "big")
                    for at in struct.unpack_from(f">{cells}H", page, start + 12)
                ]
                children.append(int.from_bytes(page[start + 8 : start + 12], "big"))
                child = self.at(children[0])
                if child[0] in (_TABLE_INNER, _INDEX_INNER):
                    left.extend(children)
                else:
                    out.update(dict.fromkeys(children, name))
        return out


__all__ = ["FREE", "trees_with_text"]
