"""Fixtures: `path_history` and the drift read that asks it
(``path_history_posix.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/verify_anchoring/history.rs`` and,
for the drift rows, through ``anchor_host.rs``. The first row is a scratch
tree as `gen_anchor_host` spells one (``@`` its resolved root): the
checkout ``@/w`` with an index, a ref and loose objects written here, byte
for byte, with no git run and no compression (each object is one stored
deflate block), so the bytes follow no zlib and no git on PATH.

- ``w``: `_root_trees` of HEAD of the checkout ``at`` over ``limit``
  commits;
- ``i``: `in_past_head` of the path ``parts`` in the checkout ``at``;
- ``d``: `verify_anchoring.detect_path_drift` of ``body`` at the recorded
  root ``root`` or through ``anchor`` (root and rule), as ``to_dict``
  lists the report.

The history of ``@/w`` is `HISTORY`: ``early/e.py`` is in the first commit
alone, ``side/s.py`` in one commit of a branch merged since, ``swap`` a
file in the first commit and a folder later, and ``src/`` in every commit
until the last two. ``other/o.py`` is on a branch HEAD does not descend
from, which HEAD's reflog names. The index holds ``docs/g.md``,
``pkg/src/a.py``, ``kept/k.py`` and the submodule ``sub``; the disk holds
the first two, ``sub`` as an empty folder and ``linked`` as a link to
nothing. ``@/bad`` is a checkout whose HEAD names a commit its store does
not hold, ``@/cut`` one whose HEAD's parent is not there (a shallow
clone's), ``@/new`` one whose branch is unborn, and ``@/plain`` no
checkout.

POSIX only, as ``anchor_host_posix.jsonl`` is.
"""

from __future__ import annotations

import hashlib
import os
import struct
import tempfile
import zlib
from pathlib import Path
from typing import Any

from bettermemory import path_history as ph
from bettermemory import verify_anchoring as va
from bettermemory.githead import head_sha, locate
from bettermemory.gitobjects import ObjectReader

from ._common import jsonl
from .gen_anchor_host import _build, _host, _placed, _report

ZERO = "0" * 40
WHO = "F <f@e.invalid> 1700000000 +0000"
CONFIG = "[core]\n\trepositoryformatversion = 0\n\tbare = false\n"

#: A folder's entries by name: a file's text, or a folder.
Folder = dict[str, "str | Folder"]


class _Store:
    """Loose objects, by path below ``.git``, in the order written."""

    def __init__(self) -> None:
        self.files: dict[str, bytes] = {}

    def put(self, kind: str, body: bytes) -> str:
        data = f"{kind} {len(body)}\0".encode() + body
        sha = hashlib.sha1(data).hexdigest()  # noqa: S324 - git's object name
        stored = b"\x01" + struct.pack("<HH", len(data), len(data) ^ 0xFFFF) + data
        self.files[f"objects/{sha[:2]}/{sha[2:]}"] = (
            b"\x78\x01" + stored + struct.pack(">I", zlib.adler32(data))
        )
        return sha

    def tree(self, folder: Folder) -> str:
        body = b""
        for name, held in sorted(folder.items()):
            if isinstance(held, str):
                mode, sha = "100644", self.put("blob", held.encode())
            else:
                mode, sha = "40000", self.tree(held)
            body += f"{mode} {name}\0".encode() + bytes.fromhex(sha)
        return self.put("tree", body)

    def commit(self, folder: Folder, parents: list[str], note: str) -> str:
        lines = "".join(f"parent {sha}\n" for sha in parents)
        body = f"tree {self.tree(folder)}\n{lines}author {WHO}\ncommitter {WHO}\n\n{note}\n"
        return self.put("commit", body.encode())


DOCS: Folder = {"docs": {"g.md": "g\n"}}
OLD: Folder = {"docs": {"g.md": "g\n", "old.md": "o\n"}}
SRC: Folder = {"src": {"a.py": "a\n", "deep": {"b.py": "b\n"}}}
SUB: Folder = {"sub": {"deep": {"x.py": "x\n"}}}
SWAP: Folder = {"swap": {"a.py": "a\n"}}
EARLY: Folder = {"early": {"e.py": "e\n"}}
FILE: Folder = {"swap": "s\n"}
SIDE: Folder = {"side": {"s.py": "s\n"}}
LESS: Folder = {"src": {"a.py": "new\n"}}
OTHER: Folder = {"other": {"o.py": "o\n"}}
LINKED: Folder = {"linked": {"l.py": "l\n"}}
#: Files at the root, all but `a.py` in no folder too.
NAMED: Folder = {"motor.py": "m\n", "Makefile": "all:\n", "a.py": "a\n"}

#: Each commit's name, parents and tree, a parent before its child. HEAD is
#: `last`.
HISTORY: tuple[tuple[str, tuple[str, ...], Folder], ...] = (
    ("first", (), OLD | SRC | EARLY | FILE | NAMED),
    ("base", ("first",), DOCS | SRC | SUB | FILE),
    ("side", ("base",), DOCS | SRC | SUB | SIDE),
    ("back", ("side",), DOCS | SRC | SUB),
    ("main", ("base",), DOCS | SRC | SUB | SWAP),
    ("merge", ("main", "back"), DOCS | SRC | SUB | SWAP | LINKED),
    ("gone", ("merge",), DOCS | LESS | LINKED),
    ("less", ("gone",), DOCS | LINKED),
    ("last", ("less",), DOCS),
    ("other", ("base",), DOCS | SRC | OTHER),
)


def _log(shas: list[str]) -> str:
    """HEAD's reflog over the commits `shas`, oldest first."""
    pairs = zip([ZERO, *shas], shas, strict=False)
    return "".join(f"{old} {new} {WHO}\tcommit: c\n" for old, new in pairs)


def _index(names: tuple[str, ...]) -> bytes:
    """A version-2 index of `names`, its stat fields zero."""
    out = b"DIRC" + struct.pack(">II", 2, len(names))
    for name in sorted(names):
        entry = bytes(40) + b"\xab" * 20 + struct.pack(">H", len(name)) + name.encode()
        out += entry + bytes(8 - len(entry) % 8)
    return out + hashlib.sha1(out).digest()  # noqa: S324 - git's own trailer


def _tree() -> tuple[tuple[str, str, str], ...]:
    store = _Store()
    made: dict[str, str] = {}
    for name, parents, held in HISTORY:
        made[name] = store.commit(held, [made[p] for p in parents], name)
    cut = _Store()
    cut_head = cut.commit(DOCS, ["ab" * 20], "cut")
    rows: list[tuple[str, str, str]] = [
        ("d", "hd", ""),
        ("d", "plain", ""),
    ]

    def checkout(at: str, head: str | None, index: bytes, held: _Store) -> None:
        for folder in ("", "/.git", "/.git/objects", "/.git/refs", "/.git/refs/heads"):
            rows.append(("d", at + folder, ""))
        rows.append(("f", f"{at}/.git/HEAD", "ref: refs/heads/main\n"))
        rows.append(("f", f"{at}/.git/config", CONFIG))
        rows.append(("x", f"{at}/.git/index", index.hex()))
        if head is not None:
            rows.append(("f", f"{at}/.git/refs/heads/main", f"{head}\n"))
        for fan in sorted({path.rsplit("/", 1)[0] for path in held.files}):
            rows.append(("d", f"{at}/.git/{fan}", ""))
        for path, data in held.files.items():
            rows.append(("x", f"{at}/.git/{path}", data.hex()))

    names = ("docs/g.md", "kept/k.py", "late.py", "pkg/src/a.py", "sub")
    checkout("w", made["last"], _index(names), store)
    log = _log([made["base"], made["other"], made["last"]])
    rows.append(("d", "w/.git/logs", ""))
    rows.append(("f", "w/.git/logs/HEAD", log))
    for folder in ("w/docs", "w/pkg", "w/pkg/src", "w/sub"):
        rows.append(("d", folder, ""))
    rows.append(("f", "w/docs/g.md", "g\n"))
    rows.append(("f", "w/pkg/src/a.py", "a\n"))
    rows.append(("l", "w/linked", "../away/linked"))
    checkout("bad", "cd" * 20, _index(("kept/k.py",)), _Store())
    checkout("cut", cut_head, _index(("docs/g.md",)), cut)
    checkout("new", None, _index(()), _Store())
    checkout("odd", None, _index(("docs/g.md",)), _Store())
    rows.append(("f", "odd/.git/HEAD", "ref: refs/heads/.invalid\n"))
    for folder in ("bad/docs", "cut/docs", "new/docs", "odd/docs", "plain/docs"):
        rows.append(("d", folder, ""))
    return tuple(rows)


LIMITS = (("w", 0), ("w", 1), ("w", 4), ("w", 6), ("w", 512), ("bad", 9), ("cut", 9))
ASKED = (
    ("w", "early/e.py"),
    ("w", "side/s.py"),
    ("w", "other/o.py"),
    ("w", "swap/a.py"),
    ("w", "swap"),
    ("w", "swap/none.py"),
    ("w", "src/deep/b.py"),
    ("w", "src/deep"),
    ("w", "src/deep/none.py"),
    ("w", "src/a.py/x.py"),
    ("w", "docs/g.md"),
    ("w", "none/x.py"),
    ("w", ""),
    ("bad", "src/a.py"),
    ("cut", "docs/g.md"),
    ("cut", "src/a.py"),
    ("new", "src/a.py"),
)
BODY = (
    "See src/a.py, src/deep/b.py, kept/k.py, early/e.py, side/s.py, "
    "other/o.py, linked/l.py, sub/deep/x.py, never/z.py, docs/h.md and "
    "docs/g.md."
)
#: Files whose folder is there: one no commit held, one that was deleted.
STAYS = "See docs/h.md, docs/old.md and docs/g.md."
#: File names alone: two deleted, one another file has, one deleted and not
#: staged, one a folder's file has, one no commit held.
ALONE = "See motor.py, Makefile, a.py, late.py, G.md and never.py."
DRIFTS: tuple[tuple[str, str | None, tuple[str | None, str] | None], ...] = (
    (BODY, "@/w", None),
    (BODY, None, ("@/w", "home_checkout")),
    (BODY, None, ("@/w", "project_checkout")),
    (BODY, "@/bad", None),
    (BODY, "@/cut", None),
    (BODY, "@/new", None),
    (BODY, "@/plain", None),
    (BODY, None, ("@/plain", "home_checkout")),
    *((STAYS, f"@/{at}", None) for at in ("w", "bad", "cut", "new", "odd", "plain")),
    (STAYS, None, ("@/w", "home_checkout")),
    *((ALONE, f"@/{at}", None) for at in ("w", "bad", "cut", "new", "odd", "plain")),
    (ALONE, None, ("@/w", "home_checkout")),
    (ALONE, None, ("@/w", "project_checkout")),
)


def generate_posix() -> dict[str, bytes]:
    """``path_history_posix.jsonl``: POSIX only, as its drift rows are."""
    tree = _tree()
    rows: list[dict[str, Any]] = [{"k": "tree", "t": [list(e) for e in tree]}]
    with tempfile.TemporaryDirectory() as scratch:
        root = os.path.join(os.path.realpath(scratch), "R")
        os.mkdir(root)
        _build(root, tree)
        with _host(root, f"{root}/hd"):
            for at, limit in LIMITS:
                found = locate(Path(root) / at)
                assert found is not None
                head = head_sha(found)
                assert head is not None
                walked = ph._root_trees(ObjectReader(found.commondir), head, limit)
                rows.append({"k": "w", "at": at, "limit": limit, "o": walked})
            for at, path in ASKED:
                found = locate(Path(root) / at)
                assert found is not None
                parts = [os.fsencode(p) for p in path.split("/") if p]
                ph._clear_folders()
                held = ph.in_past_head(found, parts)
                assert ph.in_past_head(found, parts) is held
                rows.append({"k": "i", "at": at, "parts": path, "o": held})
            for body, wroot, spec in DRIFTS:
                row: dict[str, Any] = {"k": "d", "body": body, "home": "@/hd"}
                anchor = None
                if wroot is not None:
                    row["root"] = wroot
                if spec is not None:
                    row["anchor"] = list(spec)
                    aroot = None if spec[0] is None else spec[0].replace("@", root)
                    anchor = va.ClaimAnchor(root=aroot, rule=spec[1])
                ph._clear_folders()
                va._clear_skip_memo()
                report = va.detect_path_drift(
                    body,
                    worktree_root=None if wroot is None else wroot.replace("@", root),
                    anchor=anchor,
                )
                row["o"] = _placed(_report(report), root)
                rows.append(row)
            ph._clear_folders()
            va._clear_skip_memo()
    return {
        "path_history_posix.jsonl": jsonl([{"k": "header", "cases": len(rows)}, *rows])
    }
