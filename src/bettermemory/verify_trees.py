"""The files a memory was checked against, compared with HEAD's.

The commit leg counts the commits since the stamp that changed a cited file
(`verify.resolve_commit_drift`). Counting commits answers wrongly where the
file and the commits part ways:

- A merge that puts an old text back (a conflict taken the wrong way,
  ``git merge -s ours``) equals one of its parents, so no commit in the range
  shows the change, and the memory read fresh.
- A path reached through a symbolic link, or inside a submodule, is one no
  commit of the repository names: the link or the submodule's own entry
  changed, not the path.
- A stamp's commit that HEAD no longer descends from (a squash merge, an
  amend, another branch) counts no commits at all, though its tree is still
  there and says whether the cited files are HEAD's.
- A commit that touched a cited file or a claimed value may leave it as it
  was: a change that was taken back, a merge that joined two edits elsewhere
  in the file, the commit of the very text that was checked. The stamp's
  commit does not hold that text, so the check keeps the id git gives it
  (`uncommitted`, `Memory.verified_blobs`).

`settle` takes a measurement and reads the two trees where they can say more:
a file that differs and no commit was counted for is drift, and files that are
the same in both are no drift. A claim on a name is asked again of the text at
HEAD, so a change elsewhere in its file says nothing against it.

Everything is read from the repository's files (`gitobjects.ObjectReader`),
with no git process. An object that is not here (a shallow or a partial
clone's) settles nothing, and the measurement stands.
"""

from __future__ import annotations

import hashlib
import os
import stat
import struct
import unicodedata
from collections import deque
from collections.abc import Collection, Iterable, Mapping, Sequence
from pathlib import Path
from typing import NamedTuple

from ._paths import expand_home
from .claims import Claim, claim_false_in, path_key
from .commit_anchors import relative_under
from .githead import locate
from .gitobjects import Commit, ObjectReader, TreeEntry, read_regular
from .origin import commits_since_anchor
from .origin_history import Walked
from .verify import (
    ResolvedCommitDrift,
    _claim_legs,
    _gated_claims,
    _unreadable,
)
from .verify_basis import BASIS_CONTENT, BASIS_REACHABILITY, CommitDriftUnread

__all__ = ["Trees", "settle", "uncommitted"]

#: How many links one path may cross, as the kernel's own bound.
_MAX_LINKS = 40
#: How many commits of a range are read for the ones that changed a path. The
#: count is what a row says; past this it says one. Reading one takes about a
#: millisecond, a search waits, and every new HEAD asks again.
_MAX_COMMITS = 200

_DIR, _LINK, _GITLINK = 0o040000, 0o120000, 0o160000

#: What a failed read raises (`path_history._UNREAD`), a damaged pack's too.
_FAILED = (OSError, ValueError, LookupError, OverflowError, struct.error)


class _Unread(Exception):
    """An object the answer needs is not here, or could not be read."""


#: `Memory.verified_blobs`: the id of the text each file held when it was
#: checked, for those that differed from the stamp's commit.
Blobs = Mapping[str, str | None]


class Held(NamedTuple):
    """What a tree holds at a path: ``blob``, ``tree``, ``gitlink`` (a
    submodule whose own objects are not here) or ``link`` (one that leads out
    of the repository), and the object's name."""

    kind: str
    sha: str


class Trees:
    """The trees of one working tree's repository, and of its submodules as
    they are checked out, read once each for as long as this is kept: one
    pass over many memories."""

    def __init__(self, toplevel: Path) -> None:
        self._top = toplevel
        self._readers: dict[str, ObjectReader | None] = {}
        self._commits: dict[tuple[str, str], Commit | None] = {}
        self._listed: dict[str, dict[bytes, TreeEntry]] = {}

    def _reader(self, folder: str) -> ObjectReader:
        """The object reader of the repository checked out at `folder` below
        the working tree's root, "" for the root's own."""
        if folder not in self._readers:
            # `locate`, as `verify_anchoring.holds_commit` reads: it answers
            # off POSIX too, and reading objects runs nothing.
            found = locate(self._top / folder if folder else self._top, walk=False)
            self._readers[folder] = ObjectReader(found.commondir) if found else None
        reader = self._readers[folder]
        if reader is None:
            raise _Unread
        return reader

    def commit(self, sha: str, folder: str = "") -> Commit:
        key = (folder, sha)
        if key not in self._commits:
            self._commits[key] = self._reader(folder).commit(sha)
        found = self._commits[key]
        if found is None:
            raise _Unread
        return found

    def _entry(self, folder: str, tree: str, name: str) -> TreeEntry | None:
        """The entry `name` of `tree`, under the spelling the tree stores
        (`claims.stored_spellings`)."""
        if tree not in self._listed:
            listed = self._reader(folder).tree(tree)
            if listed is None:
                raise _Unread
            self._listed[tree] = {entry.name: entry for entry in listed}
        entries = self._listed[tree]
        found = entries.get(os.fsencode(name))
        if found is None and not name.isascii():
            for form in ("NFC", "NFD"):
                spelled = os.fsencode(unicodedata.normalize(form, name))
                found = found or entries.get(spelled)
        return found

    def at(self, commit: str, path: str) -> Held | None:
        """What `path`, from the root with forward slashes, leads to in the
        tree of `commit`, through every link and submodule on the way; None
        where nothing is there."""
        found = self._follow(commit, path)
        return None if found is None else found[0]

    def _follow(self, commit: str, path: str) -> tuple[Held, str] | None:
        """`at`, with the folder of the repository that holds the object."""
        folder = ""
        above = [self.commit(commit).tree]
        names: list[str] = []
        todo = deque(path.split("/"))
        links = 0
        link = Held("link", "")
        while todo:
            name = todo.popleft()
            if name in ("", "."):
                continue
            if name == "..":
                if not names:
                    return link, folder
                names.pop()
                above.pop()
                continue
            entry = self._entry(folder, above[-1], name)
            if entry is None:
                return None
            kind = stat.S_IFMT(entry.mode)
            if kind == _DIR:
                above.append(entry.sha)
                names.append(name)
            elif kind == _LINK:
                links += 1
                target = self._reader(folder).read(entry.sha)
                if target is None or links > _MAX_LINKS:
                    raise _Unread
                link = Held("link", entry.sha)
                if target[1].startswith(b"/"):
                    return link, folder
                todo.extendleft(reversed(os.fsdecode(target[1]).split("/")))
            elif kind == _GITLINK:
                inside = "/".join(filter(None, (folder, *names, name)))
                try:
                    root = self.commit(entry.sha, inside).tree
                except _Unread:
                    root = None
                if root is None or not todo:
                    return Held("gitlink", entry.sha), folder
                folder, above, names = inside, [root], []
            elif todo:
                return None
            else:
                return Held("blob", entry.sha), folder
        return Held("tree", above[-1]), folder

    def text(self, commit: str, path: str) -> bytes | None:
        """The file `path` leads to in the tree of `commit`."""
        found = self._follow(commit, path)
        if found is None or found[0].kind != "blob":
            return None
        read = self._reader(found[1]).read(found[0].sha)
        return None if read is None else read[1]

    def moved(self, before: str, after: str, path: str) -> bool:
        """Whether `path` leads to something else in `after` than it did in
        `before`."""
        return self.at(before, path) != self.at(after, path)

    def checked(self, before: str, path: str, blobs: Blobs) -> Held | None:
        """What `path` led to when it was checked: the text in `blobs`,
        where it was not yet committed, else what `before` holds."""
        if path not in blobs:
            return self.at(before, path)
        blob = blobs[path]
        return None if blob is None else Held("blob", blob)

    def false_at(self, commit: str, claim: Claim) -> bool:
        """Whether the tree of `commit` contradicts `claim`. A file that does
        not parse, or is larger than the oracle reads, contradicts nothing."""
        found = self._follow(commit, claim.rel_path)
        if claim.kind == "absent":
            return found is not None
        if found is None:
            return True
        held, folder = found
        if held.kind != "blob" or claim.kind == "path":
            return False
        read = self._reader(folder).read(held.sha)
        return read is not None and claim_false_in(claim, read[1])


def settle(
    resolved: ResolvedCommitDrift | CommitDriftUnread | None,
    trees: Trees | None,
    *,
    cwd: Path,
    toplevel: Path | None,
    head: str | None,
    verified_head: str | None,
    anchors: Sequence[str],
    claims: Sequence[Claim],
    walked: Walked | None = None,
    blobs: Blobs | None = None,
) -> ResolvedCommitDrift | CommitDriftUnread | None:
    """`resolved`, a memory's commit leg as it was counted, or what the trees
    of the stamp's commit and HEAD say in its place (the module docstring).

    The count stands where the files did change, where the call's read budget
    ran out, and wherever an object needed here could not be read."""
    if (
        trees is None
        or toplevel is None
        or head is None
        or verified_head is None
        or verified_head == head
        or resolved is CommitDriftUnread.CALL_BUDGET
        or _unreadable(claims)
    ):
        return resolved
    claims = _gated_claims(claims)
    legs = _compared(cwd, anchors, claims, toplevel)
    if legs is None:
        return resolved
    cited, asked = legs
    blobs = blobs or {}
    try:
        if resolved is None or (
            isinstance(resolved, ResolvedCommitDrift)
            and resolved.basis == BASIS_REACHABILITY
            and not resolved.count
        ):
            return _unseen(
                trees, resolved, cwd, toplevel, head, verified_head, cited, asked,
                len(claims), walked, blobs,
            )  # fmt: skip
        waiting = _waiting(
            trees, cwd, toplevel, head, verified_head, cited, asked, walked, blobs
        )
        if _the_same(trees, verified_head, head, cited, asked, blobs, waiting):
            return ResolvedCommitDrift(0, len(claims), (), BASIS_CONTENT)
    except (_Unread, *_FAILED):
        pass
    return resolved


def _compared(
    cwd: Path, anchors: Sequence[str], claims: Sequence[Claim], toplevel: Path
) -> tuple[list[str], list[Claim]] | None:
    """The paths of a memory to compare, from the repository's root, and its
    claims on a name to ask again; None where git places none of them."""
    legs = _claim_legs(cwd, anchors, claims, toplevel)
    if legs is None:
        return None
    ungoverned, governed = legs
    named = [claim for claim in claims if claim.kind != "path"]
    narrowed = {path_key(path) for path in governed} & {
        path_key(claim.rel_path) for claim in named
    }
    # Beside what each path leads to now, the path as it is spelled: a link
    # moved to another file leads there in HEAD's tree and not in the stamp's.
    cited = [
        path
        for path in dict.fromkeys((*ungoverned, *_as_spelled(anchors, toplevel)))
        if path_key(path) not in narrowed
    ]
    return cited, [c for c in named if path_key(c.rel_path) in narrowed]


def uncommitted(
    toplevel: Path, head: str, anchors: Sequence[str], claims: Sequence[Claim]
) -> dict[str, str | None] | None:
    """`Memory.verified_blobs` for a check made now in the working tree at
    `toplevel`, whose HEAD is `head`: what the files the memory names hold,
    for those that differ from that commit; None where none does, or where
    the commit cannot be read to tell.

    The id is that of the text as it is on the disk, which is what git
    commits, but for a filter the repository sets, which is not run here:
    such a file asks for a check once more. Line ends are the one conversion
    git makes by itself."""
    claims = _gated_claims(claims)
    try:
        legs = _compared(toplevel, anchors, claims, toplevel)
        if legs is None:
            return None
        cited, asked = legs
        trees = Trees(toplevel)
        found: dict[str, str | None] = {}
        for path in dict.fromkeys((*cited, *(claim.rel_path for claim in asked))):
            before = trees.at(head, path)
            if before is not None and before.kind != "blob":
                continue
            old = None if before is None else before.sha
            try:
                os.stat(toplevel / path)
            except (FileNotFoundError, NotADirectoryError):
                if old is not None:
                    found[path] = None
                continue
            if (toplevel / path).is_dir():
                continue
            text = read_regular(toplevel / path)
            if text is None:
                continue
            ids = [_blob_id(text, head), _blob_id(text.replace(b"\r\n", b"\n"), head)]
            if old in ids:
                continue
            # A file git has not seen, or one it holds with other line ends.
            crlf = b"\r\n" in text and _holds_no_crlf(trees, head, path)
            found[path] = ids[1 if crlf else 0]
            if len(found) == _MAX_BLOBS:
                break
    except (_Unread, *_FAILED):
        return None
    return found or None


#: How many files a check keeps the text's id of.
_MAX_BLOBS = 64


def _blob_id(text: bytes, commit: str) -> str:
    """The name git gives a file of `text`, in the format of `commit`'s."""
    kind = hashlib.sha256 if len(commit) == 64 else hashlib.sha1
    return kind(b"blob %d\0" % len(text) + text, usedforsecurity=False).hexdigest()


def _holds_no_crlf(trees: Trees, commit: str, path: str) -> bool:
    text = trees.text(commit, path)
    return text is not None and b"\r\n" not in text


def _as_spelled(anchors: Sequence[str], toplevel: Path) -> Iterable[str]:
    """The anchors below `toplevel` as they are written, no link followed."""
    for anchor in anchors:
        path = expand_home(anchor)
        if os.path.isabs(path):
            below = relative_under(path, str(toplevel))
        else:
            below = path.replace(os.sep, "/")
        if below and below != "." and ".." not in below.split("/"):
            yield below


def _waiting(
    trees: Trees,
    cwd: Path,
    toplevel: Path,
    head: str,
    before: str,
    cited: Sequence[str],
    asked: Sequence[Claim],
    walked: Walked | None,
    blobs: Blobs,
) -> set[str]:
    """The files whose checked text is still to be committed, as while the
    files of one check are committed a few at a time: HEAD holds what the
    stamp's commit does, and no commit between changed that and back."""
    still = [
        path
        for path in {*cited, *(claim.rel_path for claim in asked)}
        if path in blobs and not trees.moved(before, head, path)
    ]
    if not still:
        return set()
    walk = commits_since_anchor(
        cwd, before, toplevel=toplevel, head=head, walked=walked
    )
    if walk is None or len(walk.commits) > _MAX_COMMITS:
        return set()
    return {path for path in still if not _moving(trees, walk.commits, [path])}


def _the_same(
    trees: Trees,
    before: str,
    head: str,
    cited: Sequence[str],
    asked: Sequence[Claim],
    blobs: Blobs,
    waiting: Collection[str],
) -> bool:
    """Whether every cited file is at HEAD as it was checked, or `waiting` to
    be, and every claim on a name reads there as it did. At least one of them
    must be in the trees: a path neither knows says nothing."""
    known = bool(waiting)
    for path in cited:
        if path in waiting:
            continue
        if trees.checked(before, path, blobs) != trees.at(head, path):
            return False
        known = known or trees.at(head, path) is not None
    for claim in asked:
        if claim.rel_path in waiting:
            continue
        if trees.false_at(head, claim):
            return False
        # Of a file that changed, only a value that still reads as claimed is
        # known to be untouched: a function of the same name may do another
        # thing.
        if claim.kind == "symbol" and trees.at(head, claim.rel_path) != trees.checked(
            before, claim.rel_path, blobs
        ):
            return False
        known = True
    return known


def _unseen(
    trees: Trees,
    resolved: ResolvedCommitDrift | CommitDriftUnread | None,
    cwd: Path,
    toplevel: Path,
    head: str,
    before: str,
    cited: Sequence[str],
    asked: Sequence[Claim],
    checked: int,
    walked: Walked | None,
    blobs: Blobs,
) -> ResolvedCommitDrift | CommitDriftUnread | None:
    """`resolved`, which counted no commit, or the drift no commit showed: a
    cited path that leads to another text at HEAD, or a claim HEAD's text
    contradicts, on a file that differs."""

    def differs(path: str) -> bool:
        # The stamp's text is still at HEAD while what was checked waits to
        # be committed.
        return trees.moved(before, head, path) and (
            path not in blobs
            or trees.checked(before, path, blobs) != trees.at(head, path)
        )

    moved = [path for path in cited if differs(path)]
    drifted = [
        claim
        for claim in asked
        if differs(claim.rel_path) and trees.false_at(head, claim)
    ]
    if not moved and not drifted:
        return resolved
    walk = commits_since_anchor(
        cwd, before, toplevel=toplevel, head=head, walked=walked
    )
    if walk is None:
        return resolved
    paths = [*moved, *(claim.rel_path for claim in drifted)]
    return ResolvedCommitDrift(
        max(1, _moving(trees, walk.commits, paths)),
        checked,
        tuple(claim.render() for claim in drifted),
        BASIS_REACHABILITY,
    )


def _moving(trees: Trees, commits: Sequence[str], paths: Sequence[str]) -> int:
    """How many of `commits` changed what one of `paths` leads to, a merge
    only where no other commit did: it repeats what its branch's own commits
    changed, unless it is the merge that took them back."""
    plain = merges = 0
    for sha in commits[:_MAX_COMMITS]:
        parents = trees.commit(sha).parents
        if any(trees.moved(parent, sha, path) for path in paths for parent in parents):
            if len(parents) > 1:
                merges += 1
            else:
                plain += 1
    return plain or merges
