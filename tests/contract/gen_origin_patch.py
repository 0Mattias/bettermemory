"""Fixtures: `origin_patch.py` (``origin_patch.jsonl`` and
``origin_patch_posix.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/origin_patch.rs``. This pins it to
`too_large`, `_read_key`, `local_patch_window`, `_listed`, `_memo_key`,
`_changes`, `_held` and the two memos.

``origin_patch.jsonl`` runs no git and reads no file: ``origin._git``,
``origin.repo_toplevel``, ``origin_history.located_key`` and
``history_guard``, and ``githead.gitdir_at``, ``discovery_moved``,
``locate`` and ``stamp`` are the row's (`commit_patch_stream` runs over
the scripted ``_git``). Its first line is a header; each other line is a
scenario: ``label``, ``cap`` (the memos' cap), ``steps`` and the keys of
the two memos after the last step, least recently used first (``memo``:
``[common, stamps, shas, pathspecs]``; ``read``: ``[[root, head], guard,
shas, pathspecs]``). A step holds:

- ``f``: ``large`` (`too_large`), ``window`` (`local_patch_window`) or
  ``listed`` (`_listed`, the root given);
- ``cwd`` (a folder's name or null), ``shas`` (``[text, count]`` pairs,
  each text repeated ``count`` times), ``specs``, ``top`` (the root
  given, or null), ``found`` (what `repo_toplevel` answers);
- ``keys``: ``memo`` (null: no repository; else ``dir`` and the four
  ``stamps``, each a number, null, or the name of what it raises),
  ``located`` (null or ``[root, head]``) and ``guard`` (null or a
  number);
- ``g``: git's answers in order, each stdout (``_git`` trims it) or null
  (a failure);
- ``r``: the answer, or ``{"raise": class}``; a size is decimal text,
  text holding a surrogate a list of code points;
- ``c``: the calls in order: ``["top"]``, ``["memo"]``, ``["located"]``,
  ``["guard", root]``, and ``["g", args, stdin as hex, timeout,
  empty_ok]`` with ``-O<devnull>`` for ``AS_STORED_DIFF``'s last word.

Every row holds on every platform and Python release (no path is spelled
by the host, no stamp's path is recorded, and only characters every
supported Unicode release reads alike are used): the file is not gated.

``origin_patch_posix.jsonl`` asks the host's git in a full clone made in
a temporary directory, isolated as `gen_origin_pathspecs` isolates it,
with the keys read from the files: a deletion, a typechange to a link, a
gitlink and a rename under ``--no-renames``. Each query is ``listed``
(the changes and the sizes held), ``large`` (asked twice, the second
answered by the memo) or ``window`` (None in a full clone), with the
five tallies. POSIX only and platform-gated, as
``origin_pathspecs_posix.jsonl`` is. No partial clone is made: what
``cat-file --batch-check`` does with a missing promisor blob under
``GIT_NO_LAZY_FETCH`` follows git's release, which no gate pins.
"""

from __future__ import annotations

import hashlib
import logging
import os
import subprocess
import tempfile
from contextlib import AbstractContextManager, ExitStack
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import (
    _git,
    githead,
    location_git,
    origin,
    origin_history,
    origin_patch,
)

from ._common import captured_by, dumps_line, has_surrogate, jsonl
from .gen_discovery import _clear_above
from .gen_fs_realpath import refuse_root
from .gen_origin_git import _counts, _Lines, _totals
from .gen_origin_gitfiles_attrs import _git as _pinned_git
from .gen_origin_gitfiles_attrs import _memos
from .gen_origin_gitfiles_walk import _machine, _packed
from .gen_origin_reach import _environment

_SCRIPTED = "origin_patch.jsonl"
_POSIX = "origin_patch_posix.jsonl"

A = "a" * 40
B = "b" * 40
C = "c" * 40
D = "d" * 40
E = "e" * 64
Z = "0" * 40
X1 = "1" * 40
X2 = "2" * 40
X3 = "3" * 40
X4 = "4" * 40
X5 = "5" * 40
#: A blob whose upper case differs from it, for the rows that pin the
#: lowering.
XA = "ab" * 20
MAX = origin_patch.MAX_PATCH_STREAM_BYTES
KEYED = {
    "memo": {"dir": "common", "stamps": [1, 2, None, 3]},
    "located": ["R", "H"],
    "guard": 7,
}


def _t(text: str) -> Any:
    return [ord(c) for c in text] if has_surrogate(text) else text


def mark(sha: str) -> str:
    return f"\x01{sha}"


def ch(m1: str, m2: str, o1: str, o2: str, status: str, path: str) -> str:
    return f":{m1} {m2} {o1} {o2} {status}\t{path}"


def raw(*lines: str) -> str:
    return "\n".join(lines) + "\n"


def batch(*pairs: tuple[str, Any]) -> str:
    return raw(
        *(f"{b} blob {n}" if isinstance(n, int) else f"{b} {n}" for b, n in pairs)
    )


def step(
    f: str, shas: list[Any], specs: list[str], g: list[Any], **kw: Any
) -> dict[str, Any]:
    return {
        "f": f,
        "cwd": kw.get("cwd", "w"),
        "shas": shas,
        "specs": specs,
        "top": kw.get("top", "top"),
        "found": kw.get("found"),
        "keys": kw.get("keys", {"memo": None, "located": None, "guard": None}),
        "g": g,
    }


def one(sha: str) -> list[Any]:
    return [[sha, 1]]


# A window of three commits: `A` changes x.txt (blob X1 to X2, both
# held), `B` adds y.txt (X3, missing) and `C` deletes z.txt (X4, held)
# and makes link a link (X5, missing, from X1).
WINDOW = raw(
    mark(A),
    ch("100644", "100644", X1, X2, "M", "x.txt"),
    mark(B),
    ch("000000", "100644", Z, X3, "A", "y.txt"),
    mark(C),
    ch("100644", "000000", X4, Z, "D", "z.txt"),
    ch("100644", "120000", X1, X5, "T", "link"),
)
HELD = batch((X1, 10), (X2, 20), (X3, "missing"), (X4, 40), (X5, "missing"))
ALL_HELD = batch((X1, 10), (X2, 20), (X3, 30), (X4, 40), (X5, 50))
_TEXTS_MANY = raw(f"{X1} blob {'1' * 4301}")
_TEXTS_MOST = raw(f"{X1} blob 1", f"{X2} blob {'1' * 4300}")


#: The cap row's first steps, one window each (`cap_step`), written as
#: a count and a digest.
SWEEP = 258


def win(n: int) -> dict[str, Any]:
    return {
        **KEYED,
        "memo": {"dir": f"c{n}", "stamps": [n, None, None, None]},
        "guard": n,
    }


def cap_step(n: int) -> dict[str, Any]:
    """Step `n` of the cap row's sweep: its own pathspec and keys."""
    return step("large", one(A), [f"p{n}"], [WINDOW, HELD], keys=win(n))


def _scenarios() -> list[dict[str, Any]]:
    big = str(2**64)
    huge = "9" * 45
    rows: list[dict[str, Any]] = []

    def add(label: str, steps: list[dict[str, Any]], cap: int | None = None) -> None:
        rows.append({"label": label, "cap": cap, "steps": steps})

    for f in ("large", "window"):
        add(
            f"declines-{f}",
            [
                step(f, one(A), ["x"], [], cwd=None),
                step(f, [], ["x"], []),
                step(f, one(A), [], []),
                step(f, [[A, 257]], ["x"], []),
                step(f, [[A, 257]], ["x"], [], top=None),
                step(f, one(A), ["x"], [], top=None, found=None),
                step(f, one(A), ["x"], [None], top=None, found="found"),
                step(f, one(A), ["a\nb"], []),
                step(f, one("-x"), ["x"], []),
                step(f, one(A), ["x"], [None]),
                step(f, one(A), ["x"], [WINDOW, None]),
            ],
        )
    add(
        "listing",
        [
            step("listed", [[A, 1], [B, 1], [C, 1]], ["x", "y"], [WINDOW, HELD]),
            step("listed", one(A), ["x"], [""]),
            step("listed", one(A), ["x"], [raw(mark(A))]),
            step(
                "listed",
                one(A),
                ["x"],
                [
                    raw(
                        mark(A.upper()),
                        ch("100644", "100644", XA.upper(), X2, "M", "x"),
                    ),
                    batch((XA.upper(), 1), (X2, 2)),
                ],
            ),
            step(
                "listed",
                one(A),
                ["x"],
                [
                    raw(mark(f" {A} \t"), ch("100644", "100644", X1, X2, "M", "x")),
                    batch((X1, 1)),
                ],
            ),
            step("listed", one(A), ["x"], [raw(mark("a" * 39))]),
            step("listed", one(A), ["x"], [raw(mark(A), mark("g" * 40))]),
            step(
                "listed",
                one(E),
                ["x"],
                [raw(mark(E), ch("100644", "100644", X1, X2, "M", "x")), ""],
            ),
            step(
                "listed",
                one(A),
                ["x"],
                [
                    raw(
                        ch("100644", "100644", X1, X2, "M", "early"),
                        "junk",
                        "",
                        mark(A),
                        "not a change",
                        ch("100644", "100644", X1, X2, "M", "x"),
                    ),
                    batch((X2, 2)),
                ],
            ),
            step(
                "listed",
                one(A),
                ["x"],
                [raw(mark(A), ":100644 100644 " + X1 + " " + X2 + "\tx")],
            ),
            step(
                "listed",
                one(A),
                ["x"],
                [raw(mark(A), ch("100644", "100644", X1, X2, "M", ""))],
            ),
            step(
                "listed",
                one(A),
                ["x"],
                [raw(mark(A), ":100644 100644 " + X1 + " " + X2 + " M x")],
            ),
            step(
                "listed",
                one(A),
                ["x"],
                [
                    raw(mark(A), ":100644 100644 " + X1 + "\x1c" + X2 + "  M\tx\r"),
                    batch((X1, 1), (X2, 2)),
                ],
            ),
            step(
                "listed",
                one(A),
                ["x"],
                [
                    raw(
                        mark(A),
                        ch("100644", "100644", X1, X2, "R100", "x"),
                        ch("100644", "100644", X1, X2, "M", "x"),
                        mark(A),
                        ch("100644", "100644", X3, X3, "M", "y"),
                    ),
                    batch((X1, 1), (X2, 2), (X3, 3)),
                ],
            ),
            step(
                "listed",
                one(A),
                ["x"],
                [
                    raw(
                        mark(A),
                        ch("100644", "100644", X1, X2, "M", '"a\\tb"'),
                        ch("100644", "100644", X1, X2, "M", '"caf\\303\\251"'),
                        ch("100644", "100644", X1, X2, "M", '"a"b"'),
                        ch("100644", "100644", X1, X2, "M", '""'),
                        ch("100644", "100644", X1, X2, "M", '"'),
                        ch("100644", "100644", X1, X2, "M", '"\\377"'),
                    ),
                    batch((X1, 1)),
                ],
            ),
            step(
                "listed",
                one(A),
                ["x"],
                [
                    raw(
                        mark(A),
                        ch("000000", "160000", Z, X1, "A", "sub"),
                        ch("160000", "100644", X1, X2, "T", "sub2"),
                        ch("100644", "120000", X3, X4, "T", "ln"),
                        ch("100644", "100644", "00", "0" * 64, "M", "zeros"),
                    ),
                    batch((X2, 2), (X3, 3)),
                ],
            ),
            step(
                "listed",
                one(A),
                ["x"],
                [raw(mark(A), ch("100644", "100644", X1, "é" * 40, "M", "x"))],
            ),
            step(
                "listed",
                one(A),
                ["x"],
                [raw(mark(A), ch("100644", "100644", X1, "İ" + "f" * 39, "M", "x"))],
            ),
        ],
    )
    add(
        "sizes",
        [
            step(
                "listed",
                one(A),
                ["x"],
                [
                    WINDOW.replace(X1, XA),
                    batch(
                        (XA, 0),
                        (XA.upper(), 5),
                        (X2, "tree 9"),
                        (X3, "blob 1 2"),
                        (X4, "commit 4"),
                        (X5, "missing"),
                    ),
                ],
            ),
            step(
                "listed",
                one(A),
                ["x"],
                [
                    WINDOW,
                    raw(
                        f"{X1}   blob \t 7 ",
                        f"{X2} blob ٣١",
                        f"{X3} blob 0012",
                        f"{X4} blob {big}",
                        f"{X5} blob -1",
                        "",
                        "x",
                    ),
                ],
            ),
            step("listed", one(A), ["x"], [WINDOW, raw(f"{X1} blob ²")]),
            step("listed", one(A), ["x"], [WINDOW, _TEXTS_MANY]),
            step("large", one(A), ["x"], [WINDOW, _TEXTS_MOST]),
            step("listed", one(A), ["x"], [WINDOW, None]),
            step("large", one(A), ["x"], [WINDOW, raw(f"{X1} blob {huge}")]),
            step("large", one(A), ["x"], [WINDOW, raw(f"{X2} blob {big}")]),
            step(
                "large",
                one(A),
                ["x"],
                [WINDOW, batch((X1, MAX - 70), (X2, 20), (X4, 40))],
            ),
            step(
                "large",
                one(A),
                ["x"],
                [WINDOW, batch((X1, MAX - 69), (X2, 20), (X4, 40))],
            ),
            step("large", one(A), ["x"], [WINDOW, batch((X1, MAX // 2), (X2, 1))]),
            step("large", one(A), ["x"], [WINDOW, batch((X3, MAX + 1), (X4, MAX))]),
            step("large", one(A), ["x"], [WINDOW, batch((X2, MAX), (X4, 1))]),
            # The bound: the blobs read sum to exactly MAX, then to MAX + 1.
            step("large", one(A), ["x"], [WINDOW, batch((X2, MAX - 40), (X4, 40))]),
            step("large", one(A), ["x"], [WINDOW, batch((X2, MAX - 40), (X4, 41))]),
            # Exactly MAX_PATCH_STREAM_COMMITS commits: listed and checked.
            step("large", [[A, 256]], ["x"], [WINDOW, HELD]),
            step("large", one(A), ["x"], [WINDOW, ""]),
            step("large", one(A), ["x"], [""]),
        ],
    )
    add(
        "windows",
        [
            step("window", [[A, 1], [B, 1], [C, 1]], ["x"], [WINDOW, ALL_HELD]),
            step(
                "window",
                [[A, 1], [B, 1], [C, 1]],
                ["x"],
                [WINDOW, HELD, "diff a\n+x\n"],
            ),
            step(
                "window",
                [[C, 1], [A.upper(), 1], [B, 1], [A, 1]],
                ["x", "y"],
                [WINDOW, HELD, " diff \n"],
            ),
            step("window", [[A, 1], [B, 1], [C, 1]], ["x"], [WINDOW, HELD, ""]),
            step("window", [[A, 1], [B, 1], [C, 1]], ["x"], [WINDOW, HELD, None]),
            step("window", [[B, 1], [C, 1]], ["x"], [WINDOW, HELD]),
            step("window", [["bbbbbbb", 1], [A, 1]], ["x"], [WINDOW, HELD, "s\n"]),
            # A counted commit named in upper case is not streamed.
            step(
                "window",
                [[A, 1], [B.upper(), 1], [C, 1]],
                ["x"],
                [WINDOW, HELD, "s\n"],
            ),
            # Exactly MAX_PATCH_STREAM_COMMITS commits: split and streamed.
            step("window", [[A, 256]], ["x"], [WINDOW, HELD, "s\n"]),
            # A blob cat-file names in upper case is held lowered: `A` is
            # local, `B` counted.
            step(
                "window",
                [[A, 1], [B, 1]],
                ["x"],
                [
                    raw(
                        mark(A),
                        ch("100644", "100644", X2, XA, "M", "x"),
                        mark(B),
                        ch("000000", "100644", Z, X3, "A", "y"),
                    ),
                    batch((X2, 1), (XA.upper(), 7), (X3, "missing")),
                    "s\n",
                ],
            ),
            step(
                "window",
                one(A),
                ["x"],
                [raw(mark(A), ch("000000", "160000", Z, X1, "A", "sub"))],
            ),
            step("window", one(A), ["x"], [raw(mark(A))]),
            step(
                "window",
                one(A),
                ["x"],
                [
                    raw(
                        mark(A),
                        ch("100644", "100644", X1, X2, "M", "x"),
                        ch("100644", "100644", X1, X2, "M", "x"),
                    ),
                    "",
                ],
            ),
            step(
                "window",
                [[A, 1], [B, 1], [C, 1]],
                ["x"],
                [WINDOW, HELD, 'diff --git "a/\\303\\251" "b/\\303\\251"\n'],
            ),
        ],
    )
    keyed2 = {**KEYED, "memo": {"dir": "common", "stamps": [1, 2, None, 4]}}
    add(
        "memo",
        [
            step("large", one(A), ["x"], [WINDOW, HELD], keys=KEYED),
            step("large", one(A), ["x"], [], keys=KEYED),
            step("large", one(A.upper()), ["x"], [], keys=KEYED),
            step("window", one(A), ["x"], ["stream\n"], keys=KEYED),
            step("listed", one(A), ["x"], [], keys=KEYED),
            step("large", one(A), ["x", "y"], [WINDOW, HELD], keys=KEYED),
            step("large", one(A), ["y", "x"], [WINDOW, HELD], keys=KEYED),
            step("window", one(A), ["x"], [WINDOW, HELD, "again\n"], keys=keyed2),
            step("large", one(A), ["x"], [], keys={**keyed2, "guard": 8}),
            step("large", one(A), ["x"], [], keys={**keyed2, "located": ["R", "H2"]}),
            step("large", one(B), ["x"], [WINDOW, ""], keys=KEYED),
            step("large", one(B), ["x"], [], keys=KEYED),
        ],
    )
    # `_READ` answers past the bound as it answers under it: the sums
    # exactly MAX (false) and MAX + 1 (true), each asked again with no git.
    add(
        "memo-bound",
        [
            step(
                "large",
                one(A),
                ["x"],
                [WINDOW, batch((X2, MAX - 40), (X4, 40))],
                keys=KEYED,
            ),
            step("large", one(A), ["x"], [], keys=KEYED),
            step(
                "large",
                one(A),
                ["y"],
                [WINDOW, batch((X2, MAX - 40), (X4, 41))],
                keys=KEYED,
            ),
            step("large", one(A), ["y"], [], keys=KEYED),
        ],
    )
    # `_MEMO`'s key holds the commits lowered: the upper-case listing is
    # answered by the memo.
    add(
        "memo-lowered",
        [
            step("listed", one(A), ["x"], [WINDOW, HELD], keys=KEYED),
            step("listed", one(A.upper()), ["x"], [], keys=KEYED),
        ],
    )
    for name, keys in (
        ("no-repository", {**KEYED, "memo": None, "located": None}),
        ("no-head", {**KEYED, "located": None}),
        ("no-guard", {**KEYED, "guard": None}),
        (
            "stamp-raises",
            {**KEYED, "memo": {"dir": "common", "stamps": [1, "OSError", None, 3]}},
        ),
        (
            "stamp-value",
            {**KEYED, "memo": {"dir": "common", "stamps": [1, 2, None, "ValueError"]}},
        ),
    ):
        add(
            f"uncached-{name}",
            [
                step("large", one(A), ["x"], [WINDOW, HELD], keys=keys),
                step("large", one(A), ["x"], [WINDOW, HELD], keys=keys),
                step("window", one(A), ["x"], [WINDOW, HELD, "s\n"], keys=keys),
            ],
        )
    add(
        "failures-not-kept",
        [
            step("large", one(A), ["x"], [None], keys=KEYED),
            step("large", one(A), ["x"], [WINDOW, None], keys=KEYED),
            step("window", one(A), ["x"], [WINDOW, HELD, None], keys=KEYED),
            step("window", one(A), ["x"], ["stream\n"], keys=KEYED),
            step("large", one(A), ["x"], [], keys=KEYED),
        ],
    )

    add(
        "eviction",
        [
            step("large", one(A), ["x"], [WINDOW, HELD], keys=win(1)),
            step("large", one(A), ["y"], [WINDOW, HELD], keys=win(2)),
            step("large", one(A), ["x"], [WINDOW, HELD], keys=win(1)),
            step("large", one(A), ["z"], [WINDOW, HELD], keys=win(3)),
            step("large", one(A), ["y"], [WINDOW, HELD], keys=win(2)),
            step("listed", one(A), ["x"], [WINDOW, HELD], keys=win(1)),
            step("listed", one(A), ["z"], [WINDOW, HELD], keys=win(3)),
            step("large", one(A), ["x"], [WINDOW, HELD], keys=win(1)),
        ],
        cap=2,
    )
    add(
        "cap",
        [cap_step(n) for n in range(SWEEP)]
        + [
            step("large", one(A), ["p1"], [WINDOW, HELD], keys=win(1)),
            step("large", one(A), ["p257"], [WINDOW, HELD], keys=win(257)),
        ],
    )
    return rows


def _named(shas: list[Any]) -> list[str]:
    return [sha for sha, count in shas for _ in range(count)]


def _arg(word: str) -> Any:
    return "-O<devnull>" if word == f"-O{os.devnull}" else _t(word)


def _window(value: Any) -> Any:
    if value is None:
        return None
    return {
        "stream": _t(value.stream),
        "counted": sorted(value.counted),
        "touched": sorted(_t(p) for p in value.touched),
        "deleted": sorted(_t(p) for p in value.deleted),
    }


def _listing(value: Any) -> Any:
    if value is None:
        return None
    changes, held = value
    return {
        "changes": {
            sha: [[_t(c.path), c.status, list(c.blobs)] for c in found]
            for sha, found in changes.items()
        },
        "held": {blob: str(size) for blob, size in held.items()},
    }


class _Script:
    def __init__(self, row: dict[str, Any]) -> None:
        self.row = row
        self.answers = list(row["g"])
        self.calls: list[Any] = []

    def git(
        self,
        cwd: Any,
        *args: str,
        timeout: float = 1.0,
        empty_ok: bool = False,
        stdin: bytes | None = None,
        **_: Any,
    ) -> str | None:
        text = (stdin or b"").decode("utf-8", "surrogateescape")
        self.calls.append(["g", [_arg(a) for a in args], _t(text), timeout, empty_ok])
        answer = self.answers.pop(0)
        return None if answer is None else answer.strip()

    def toplevel(self, cwd: Any) -> Path | None:
        self.calls.append(["top"])
        found = self.row["found"]
        return None if found is None else Path(found)

    def gitdir_at(self, root: Any) -> Any:
        self.calls.append(["memo"])
        memo = self.row["keys"]["memo"]
        return None if memo is None else SimpleNamespace(commondir=memo["dir"])

    def stamp(self, path: Any, **_: Any) -> Any:
        stamps = self.row["keys"]["memo"]["stamps"]
        name = os.path.basename(path)
        value = stamps[["pack", "alternates", "config", "shallow"].index(name)]
        if value == "OSError":
            raise OSError(5, "scripted")
        if value == "ValueError":
            raise ValueError("scripted")
        return value

    def located(self, toplevel: Any) -> Any:
        self.calls.append(["located"])
        located = self.row["keys"]["located"]
        return None if located is None else tuple(located)

    def guard(self, root: Any) -> Any:
        self.calls.append(["guard", str(root)])
        return self.row["keys"]["guard"]


def _ask(row: dict[str, Any]) -> Any:
    shas = _named(row["shas"])
    cwd = None if row["cwd"] is None else Path(row["cwd"])
    top = None if row["top"] is None else Path(row["top"])
    try:
        if row["f"] == "large":
            return origin_patch.too_large(cwd, shas, row["specs"], toplevel=top)
        if row["f"] == "window":
            return _window(
                origin_patch.local_patch_window(cwd, shas, row["specs"], toplevel=top)
            )
        assert top is not None
        return _listing(origin_patch._listed(top, shas, row["specs"]))
    except UnicodeEncodeError:
        return {"raise": "UnicodeEncodeError"}
    except ValueError:
        return {"raise": "ValueError"}


#: Git answers written once, in the header, and named by ``{"ref": name}``.
_TEXTS = {
    "WINDOW": WINDOW,
    "HELD": HELD,
    "ALL_HELD": ALL_HELD,
    "MANY": _TEXTS_MANY,
    "MOST": _TEXTS_MOST,
}


def _ref(answer: Any) -> Any:
    for name, text in _TEXTS.items():
        if answer == text:
            return {"ref": name}
    return answer


def _digest(value: Any) -> str:
    return hashlib.sha256(dumps_line(value).encode("ascii")).hexdigest()


def _keys(keys: list[Any]) -> dict[str, Any]:
    return {
        "count": len(keys),
        "first": keys[0],
        "last": keys[-1],
        "digest": _digest(keys),
    }


def _scripted() -> bytes:
    rows: list[Any] = []
    for scenario in _scenarios():
        cap = scenario["cap"]
        origin_patch._clear_memo()
        done = []
        with mock.patch.object(
            origin_patch, "_MEMO_CAP", cap or origin_patch._MEMO_CAP
        ):
            for given in scenario["steps"]:
                script = _Script(given)
                with (
                    mock.patch.object(origin, "_git", script.git),
                    mock.patch.object(origin, "repo_toplevel", script.toplevel),
                    mock.patch.object(githead, "gitdir_at", script.gitdir_at),
                    mock.patch.object(githead, "discovery_moved", lambda: False),
                    mock.patch.object(githead, "locate", lambda *a, **k: None),
                    mock.patch.object(githead, "stamp", script.stamp),
                    mock.patch.object(origin_history, "located_key", script.located),
                    mock.patch.object(origin_history, "history_guard", script.guard),
                ):
                    answer = _ask(given)
                # Only the answers git was asked for are kept: a memo's hit
                # leaves the rest unread.
                used = given["g"][: len(given["g"]) - len(script.answers)]
                done.append({**given, "g": used, "r": answer, "c": script.calls})
            memo = [
                [d, list(s), list(sh), list(sp)] for d, s, sh, sp in origin_patch._MEMO
            ]
            read = [
                [list(k), g, list(sh), list(sp)] for k, g, sh, sp in origin_patch._READ
            ]
        origin_patch._clear_memo()
        row: dict[str, Any] = {"label": scenario["label"], "cap": cap}
        if scenario["label"] == "cap":
            # The sweep's steps are `cap_step(n)`: their answers and calls,
            # and the 256 keys of each memo, are pinned as a digest.
            swept, done = done[:SWEEP], done[SWEEP:]
            row["sweep"] = {
                "count": SWEEP,
                "digest": _digest([[d["r"], d["c"]] for d in swept]),
            }
            row["memo"] = _keys(memo)
            row["read"] = _keys(read)
        else:
            row["memo"] = memo
            row["read"] = read
        row["steps"] = [{**d, "g": [_ref(a) for a in d["g"]]} for d in done]
        rows.append(row)
    header = {
        "rows": len(rows),
        "max": MAX,
        "cap": origin_patch._MEMO_CAP,
        "texts": dict(_TEXTS),
    }
    return jsonl([header, *rows])


#: The full clone's commits: `c1` adds files, `c2` edits one, deletes one,
#: renames one, makes one a link and adds a gitlink; `c3` removes the
#: gitlink and makes the link a file again.
_STEPS: list[list[Any]] = [
    ["git", ".", "init", "-q", "-b", "trunk", "repo"],
    [
        "commit",
        "repo",
        "c1",
        {
            "a.txt": "1\n2\n",
            "gone.txt": "g\n",
            "old.txt": "o\n" * 50,
            "ln": "t\n",
            "bin.dat": "\x00\x01\x00\n",
        },
    ],
    ["write", "repo/a.txt", "1\nchanged\n"],
    ["git", "repo", "rm", "-q", "gone.txt"],
    ["git", "repo", "mv", "old.txt", "new.txt"],
    ["git", "repo", "rm", "-q", "ln"],
    ["link", "repo/ln", "a.txt"],
    ["git", "repo", "add", "a.txt", "ln"],
    [
        "git",
        "repo",
        "update-index",
        "--add",
        "--cacheinfo",
        "160000," + "f" * 40 + ",sub",
    ],
    ["git", "repo", "commit", "-qm", "c2"],
    ["git", "repo", "tag", "c2"],
    ["git", "repo", "rm", "-q", "--cached", "sub"],
    ["git", "repo", "rm", "-q", "ln"],
    ["commit", "repo", "c3", {"ln": "file again\n"}],
]

_ALL = ["a.txt", "gone.txt", "old.txt", "new.txt", "ln", "sub", "bin.dat"]

#: Each query: ``[kind, cwd, [[tag, count]...], pathspecs, top]``.
_QUERIES: list[list[Any]] = [
    ["listed", "repo", [["c1", 1], ["c2", 1], ["c3", 1]], _ALL, "<root>/repo"],
    ["listed", "repo", [["c2", 1]], ["sub", "ln"], "<root>/repo"],
    ["listed", "repo", [["c3", 1], ["c1", 1]], ["a.txt"], "<root>/repo"],
    ["listed", "repo", [["e" * 40, 1]], ["a.txt"], "<root>/repo"],
    ["large", "repo", [["c1", 1], ["c2", 1], ["c3", 1]], _ALL, None],
    ["large", "repo", [["c2", 1]], ["new.txt"], "<root>/repo"],
    ["window", "repo", [["c1", 1], ["c2", 1], ["c3", 1]], _ALL, None],
    ["window", "repo", [["c2", 1]], ["ln"], "<root>/repo"],
]


def _posix() -> bytes:
    from .gen_origin_pathspecs import HOME, _home

    run = subprocess.run
    with tempfile.TemporaryDirectory() as folder:
        root = Path(os.path.realpath(folder))
        _clear_above(str(root))
        environment = _environment(root)
        tick = [0]
        tags: dict[str, str] = {}

        def put(text: str) -> str:
            return text.replace("<root>", str(root))

        def git(at: str, *args: str) -> str:
            env = dict(environment)
            stamp = f"2001-02-03T04:05:{tick[0]:02d}Z"
            env.update(GIT_AUTHOR_DATE=stamp, GIT_COMMITTER_DATE=stamp)
            done = run(
                ["git", "-c", f"core.hooksPath={os.devnull}", *map(put, args)],
                cwd=root / at,
                env=env,
                capture_output=True,
                check=True,
                text=True,
            )
            return done.stdout

        def do(op: str, *args: Any) -> None:
            if op == "git":
                git(*args)
            elif op == "commit":
                at, tag, files = args
                for name, text in files.items():
                    path = root / at / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(text.encode("utf-8"))
                    git(at, "add", "--", name)
                tick[0] += 1
                git(at, "commit", "-qm", tag)
                git(at, "tag", tag)
            elif op == "write":
                (root / args[0]).write_bytes(args[1].encode("utf-8"))
            elif op == "link":
                (root / args[0]).symlink_to(put(args[1]))
            else:
                raise AssertionError(op)
            tick[0] += 1

        def call(command: list[str], **kw: Any) -> Any:
            env = dict(environment)
            env.update(origin_history.AS_STORED_ENV)
            return run(command, **{**kw, "env": env})

        for op, *args in _STEPS:
            do(op, *args)
        for tag in git("repo", "tag").split():
            tags[tag] = git("repo", "rev-parse", tag).strip()

        def ask(query: list[Any]) -> Any:
            kind, cwd, shas, specs, top = query
            named = [tags.get(n, n) for n, count in shas for _ in range(count)]
            at = root / cwd
            given = None if top is None else Path(put(top))
            if kind == "listed":
                assert given is not None
                return _listing(origin_patch._listed(given, named, specs))
            if kind == "large":
                first = origin_patch.too_large(at, named, specs, toplevel=given)
                return [first, origin_patch.too_large(at, named, specs, toplevel=given)]
            return _window(
                origin_patch.local_patch_window(at, named, specs, toplevel=given)
            )

        answers = []
        for query in _QUERIES:
            origin_patch._clear_memo()
            contexts: list[AbstractContextManager[Any]] = [
                _counts(),
                _machine(root),
                _pinned_git(),
                _memos(),
                _packed(),
                _home(root, HOME),
                captured_by(_git.log, _Lines(), logging.DEBUG),
                captured_by(origin.log, _Lines(), logging.DEBUG),
                mock.patch.object(
                    location_git,
                    "_machine_configs",
                    return_value=(str(root / "machine"),),
                ),
                mock.patch.object(location_git, "_STAMPED_READS", {}),
                mock.patch.object(location_git, "_FRESH_READS", {}),
                mock.patch("subprocess.run", call),
            ]
            with ExitStack() as stack:
                for context in contexts:
                    stack.enter_context(context)
                answers.append([*query, ask(query), _totals()])
            origin_patch._clear_memo()
        data = jsonl(
            [
                {
                    "queries": len(answers),
                    "tags": dict(sorted(tags.items())),
                    "steps": _STEPS,
                },
                *answers,
            ]
        )
        return data.replace(str(root).encode(), b"<root>")


def generate() -> dict[str, bytes]:
    return {_SCRIPTED: _scripted()}


def generate_posix() -> dict[str, bytes]:
    refuse_root()
    return {_POSIX: _posix()}


__all__ = ["generate", "generate_posix"]
