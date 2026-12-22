"""Fixtures: `path_history` and the drift read that asks it
(``path_history_posix.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/verify_anchoring/history.rs`` and,
for the drift rows, through ``anchor_host.rs``. The first row is a scratch
tree as `gen_anchor_host` spells one (``@`` its resolved root): the
checkout ``@/w`` with an index, a reflog and loose objects written here,
byte for byte, with no git run and no compression (each object is one
stored deflate block), so the bytes follow no zlib and no git on PATH.

- ``p``: `probe_positions` of ``n``;
- ``h``: `_heads` of the log ``log``;
- ``i``: `in_past_head` of the path ``parts`` in the checkout ``at``;
- ``d``: `verify_anchoring.detect_path_drift` of ``body`` at the recorded
  root ``root`` or through ``anchor`` (root and rule), as ``to_dict``
  lists the report.

The history of ``@/w``, by position in the reflog (0 the newest):
``early/e.py`` is in the oldest commit alone, ``brief/x.py`` in the commit
at position 20 alone, which is not read, ``long/l.py`` from 20 to 40, and
``src/deep/b.py`` and ``src/a.py`` in every commit but the newest three.
The index holds ``docs/g.md``, ``pkg/src/a.py`` and ``kept/k.py``; the disk
holds the first two. ``@/bad`` is a checkout whose reflog names a commit
its store does not hold, ``@/new`` one with no reflog, and ``@/plain`` no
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
from bettermemory.githead import locate

from ._common import jsonl
from .gen_anchor_host import _build, _host, _placed, _report

COMMITS = 50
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

    def commit(self, folder: Folder, note: int) -> str:
        tree = self.tree(folder)
        body = f"tree {tree}\nauthor {WHO}\ncommitter {WHO}\n\nc{note}\n"
        return self.put("commit", body.encode())


def _held_at(position: int) -> Folder:
    """The tree of the commit at `position` of the reflog, 0 the newest."""
    folder: Folder = {"docs": {"g.md": "g\n"}}
    if position >= 3:
        folder["src"] = {"a.py": "a\n", "deep": {"b.py": "b\n"}}
    if position == 20:
        folder["brief"] = {"x.py": "x\n"}
    if 20 <= position <= 40:
        folder["long"] = {"l.py": "l\n"}
    if position == COMMITS - 1:
        folder["early"] = {"e.py": "e\n"}
    return folder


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
    shas = [store.commit(_held_at(p), p) for p in reversed(range(COMMITS))]
    rows: list[tuple[str, str, str]] = [
        ("d", "hd", ""),
        ("d", "plain", ""),
    ]

    def checkout(at: str, log: str | None, index: bytes) -> None:
        for folder in ("", "/.git", "/.git/objects", "/.git/refs", "/.git/refs/heads"):
            rows.append(("d", at + folder, ""))
        rows.append(("f", f"{at}/.git/HEAD", "ref: refs/heads/main\n"))
        rows.append(("f", f"{at}/.git/config", CONFIG))
        rows.append(("x", f"{at}/.git/index", index.hex()))
        if log is not None:
            rows.append(("d", f"{at}/.git/logs", ""))
            rows.append(("f", f"{at}/.git/logs/HEAD", log))

    checkout("w", _log(shas), _index(("docs/g.md", "kept/k.py", "pkg/src/a.py")))
    for folder in ("w/docs", "w/pkg", "w/pkg/src"):
        rows.append(("d", folder, ""))
    rows.append(("f", "w/docs/g.md", "g\n"))
    rows.append(("f", "w/pkg/src/a.py", "a\n"))
    for fan in sorted({path.rsplit("/", 1)[0] for path in store.files}):
        rows.append(("d", f"w/.git/{fan}", ""))
    for path, data in store.files.items():
        rows.append(("x", f"w/.git/{path}", data.hex()))
    checkout("bad", _log(["ab" * 20, "cd" * 20]), _index(("kept/k.py",)))
    checkout("new", None, _index(()))
    return tuple(rows)


COUNTS = (0, 1, 2, 7, 8, 9, 10, 16, 17, 18, 50, 64, 65, 1000)
A, B, C = "a" * 40, "b" * 40, "c" * 64
LOGS = (
    "",
    f"{ZERO} {A} {WHO}\tcommit (initial): a\n",
    f"{ZERO} {A} {WHO}\ta\n{A} {A} {WHO}\tsame\n{A} {B} {WHO}\tb\n",
    f"{A} {B} {WHO}\tcut log: the old name counts\n{B} {A} {WHO}\tback\n",
    f"{A} {C} {WHO}\tlong name\nnot a line\n{A[:39]} {B} {WHO}\tshort\n",
    f"{A} {B}\n{A.upper()} {B} {WHO}\tupper\n{A} {B} {WHO}\tno newline",
    f"{A} {B} {WHO}\tb\n{B} {ZERO} {WHO}\tunborn again\n",
)
ASKED = (
    ("w", "early/e.py"),
    ("w", "brief/x.py"),
    ("w", "long/l.py"),
    ("w", "src/deep/b.py"),
    ("w", "src/deep"),
    ("w", "src/deep/none.py"),
    ("w", "src/a.py/x.py"),
    ("w", "docs/g.md"),
    ("w", "none/x.py"),
    ("w", ""),
    ("bad", "src/a.py"),
    ("new", "src/a.py"),
)
BODY = (
    "See src/a.py, src/deep/b.py, kept/k.py, early/e.py, brief/x.py, "
    "never/z.py, docs/h.md and docs/g.md."
)
DRIFTS: tuple[tuple[str, str | None, tuple[str | None, str] | None], ...] = (
    (BODY, "@/w", None),
    (BODY, None, ("@/w", "home_checkout")),
    (BODY, None, ("@/w", "project_checkout")),
    (BODY, "@/bad", None),
    (BODY, "@/new", None),
    (BODY, "@/plain", None),
    (BODY, None, ("@/plain", "home_checkout")),
)


def generate_posix() -> dict[str, bytes]:
    """``path_history_posix.jsonl``: POSIX only, as its drift rows are."""
    tree = _tree()
    rows: list[dict[str, Any]] = [{"k": "tree", "t": [list(e) for e in tree]}]
    rows += [{"k": "p", "n": n, "o": ph.probe_positions(n)} for n in COUNTS]
    rows += [{"k": "h", "log": log, "o": ph._heads(log.encode())} for log in LOGS]
    with tempfile.TemporaryDirectory() as scratch:
        root = os.path.join(os.path.realpath(scratch), "R")
        os.mkdir(root)
        _build(root, tree)
        with _host(root, f"{root}/hd"):
            for at, path in ASKED:
                found = locate(Path(root) / at)
                assert found is not None
                parts = [os.fsencode(p) for p in path.split("/") if p]
                ph._clear_roots()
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
                ph._clear_roots()
                va._clear_skip_memo()
                report = va.detect_path_drift(
                    body,
                    worktree_root=None if wroot is None else wroot.replace("@", root),
                    anchor=anchor,
                )
                row["o"] = _placed(_report(report), root)
                rows.append(row)
            ph._clear_roots()
            va._clear_skip_memo()
    return {
        "path_history_posix.jsonl": jsonl([{"k": "header", "cases": len(rows)}, *rows])
    }
