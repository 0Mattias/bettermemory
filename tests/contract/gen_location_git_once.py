"""Fixtures: location_git's process-wide reads (``location_git_once.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/location_git.rs`` (unit
locgitonce). This pins it to `location_git`'s `_asked_branch` (its git
half: `_SYMBOLIC_HEAD` asked within `FETCH_BUDGET`, bytes out),
`_sources_once` and `_clear_above` as `_caches.clear_all` runs it.

No git runs: `_git_runner.run_git` answers the case's completed process
(or None, or raises), and `file_stamp` answers None, so the stamps
`_asked_branch` takes before asking (`gitconfig::remotes`'s) read
nothing. `gitsystem.sources` answers the case's values in turn, raising
where the value is null.

Each line holds ``k`` and the case's inputs, and ``r``:

- ``branch``: ``git_dir``, ``run`` (null: no answer; ``"raise"``; else
  ``[returncode, stdout as hex]``); ``r`` is ``call`` (the arguments
  `run_git` was given: ``args``, ``git_dir``, ``timeout`` as `repr`,
  ``text``) and ``a`` (``"unsettled"``, ``"elsewhere"``, ``{"name":
  hex}`` or ``"raised"``);
- ``sources``: ``answers`` (the asks' answers in turn, null to raise)
  and ``reads``; ``r`` is each read's answer (``"raised"`` where it
  raised) and ``asks``;
- ``above``: ``keys`` put into `_ABOVE`; ``r`` is whether `_clear_above`
  is registered, and `_ABOVE`'s keys before and after `_caches.clear_all`.
"""

from __future__ import annotations

import subprocess
from typing import Any
from unittest import mock

from bettermemory import _caches
from bettermemory import _git as G
from bettermemory import gitsystem as GS
from bettermemory import location_git as LG
from bettermemory.gitconfig import UNSETTLED

from ._common import jsonl


class _Raised(Exception):
    pass


def _branch(case: dict[str, Any]) -> dict[str, Any]:
    seen: list[Any] = []

    def run_git(args: Any, **kw: Any) -> Any:
        seen.append(
            {
                "args": list(args),
                "git_dir": kw.get("git_dir"),
                "timeout": repr(kw.get("timeout")),
                "text": kw.get("text"),
            }
        )
        run = case["run"]
        if run is None:
            return None
        if run == "raise":
            raise _Raised
        return subprocess.CompletedProcess(
            list(args), run[0], stdout=bytes.fromhex(run[1]), stderr=b""
        )

    # The stamps `_asked_branch` takes go into `files`, which no row
    # reads, and `file_stamp` answers a path it cannot stat without
    # raising, so `file_stamp` is left as it is.
    files: list[Any] = []
    with mock.patch.object(G, "run_git", run_git):
        got: Any
        try:
            got = LG._asked_branch("/c", case["git_dir"], files)
        except _Raised:
            got = "raised"
    if got == "raised":
        a: Any = got
    elif got is UNSETTLED:
        a = "unsettled"
    elif got is None:
        a = "elsewhere"
    else:
        a = {"name": got.hex()}
    return {"call": seen[0], "a": a}


def _sources(case: dict[str, Any]) -> dict[str, Any]:
    answers = list(case["answers"])
    asks = [0]

    def sources() -> Any:
        asks[0] += 1
        value = answers.pop(0)
        if value is None:
            raise _Raised
        return value

    out: list[Any] = []
    with mock.patch.object(GS, "sources", sources):
        read = LG._sources_once()
        for _ in range(case["reads"]):
            try:
                out.append(read())
            except _Raised:
                out.append("raised")
    return {"reads": out, "asks": asks[0]}


def _above(case: dict[str, Any]) -> dict[str, Any]:
    LG._clear_above()
    for k in case["keys"]:
        LG._ABOVE[k] = (0.0, 0.0, None)  # type: ignore[assignment]
    before = list(LG._ABOVE)
    registered = LG._clear_above in _caches._CLEARERS
    _caches.clear_all()
    return {"registered": registered, "before": before, "after": list(LG._ABOVE)}


def _branch_cases() -> list[dict[str, Any]]:
    def out(rc: int, data: bytes) -> list[Any]:
        return [rc, data.hex()]

    runs: list[Any] = [
        None,
        "raise",
        out(0, b"refs/heads/main\n"),
        out(0, b"refs/heads/main"),
        out(0, b"refs/heads/main\n\n\n"),
        out(0, b"refs/heads/\n"),
        out(0, b"refs/heads/a\r\n"),
        out(0, b"refs/heads/x\n "),
        out(0, b"refs/heads/\xff\xfe/\x00z\n"),
        out(0, b"refs/tags/v1\n"),
        out(0, b"REFS/HEADS/main\n"),
        out(0, b" refs/heads/main\n"),
        out(0, b""),
        out(0, b"\n"),
        out(1, b"refs/heads/main\n"),
        out(1, b""),
        out(128, b"refs/heads/main\n"),
        out(2, b""),
        out(-9, b""),
        out(-1, b"refs/heads/main\n"),
    ]
    return [{"git_dir": "/r/.git", "run": r} for r in runs] + [
        {"git_dir": "/r/.git/worktrees/w\udc80", "run": out(0, b"refs/heads/w\n")}
    ]


def _sources_cases() -> list[dict[str, Any]]:
    return [
        {"answers": ["s1", "s2"], "reads": 3},
        {"answers": [None, "s1", "s2"], "reads": 3},
        {"answers": [None, None, "s1"], "reads": 4},
        {"answers": [None], "reads": 1},
        {"answers": [], "reads": 0},
    ]


def _lines() -> list[dict[str, Any]]:
    lines: list[dict[str, Any]] = []
    for case in _branch_cases():
        line = {"k": "branch", **case, "r": _branch(case)}
        if any(0xD800 <= ord(c) <= 0xDFFF for c in case["git_dir"]):
            line["git_dir"] = {"cps": [ord(c) for c in case["git_dir"]]}
            line["r"]["call"]["git_dir"] = line["git_dir"]
        lines.append(line)
    for case in _sources_cases():
        lines.append({"k": "sources", **case, "r": _sources(case)})
    for keys in ([], ["/a"], ["/a", "/bé"]):
        lines.append({"k": "above", "keys": keys, "r": _above({"keys": keys})})
    return lines


def generate() -> dict[str, bytes]:
    lines = _lines()
    header = {"fixture": "location_git_once", "cases": len(lines)}
    return {"location_git_once.jsonl": jsonl([header, *lines])}
