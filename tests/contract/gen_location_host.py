"""Fixture: a location capture bound to the host (``location_host.jsonl``,
ungated).

The native build reads it in
``native/crates/bettermemory-core/src/location_host.rs``.

Every git call runs through the reference's own `_git.run_git` with
`subprocess.run` replaced by a recorder that returns or raises a scripted
outcome, `os.environ` by a small fixed map, and the budget's clock by
scripted values. No git runs, no repository is read (the object reader is
a scripted incomplete one) and every exception text is a scripted string,
so no row follows the Python release or the platform: not gated. The
capture rows script `signature`, both clocks, `_capture_uncached`,
`config_unchanged` and `record_working_tree` as ``location_cache.jsonl``
does, and pin only the raise cases; that file holds the rest.

One JSON object per line, keys sorted, ASCII. The first line is the
header (``{"k": "header", "cases": n, "environ": [[name, value], ...]}``).
Every other line is one of:

- ``{"k": "git", ...}``: one question over the runner. ``op`` is ``git``
  (`location_git._git(gd, a, in)`), ``expand`` (`RepositoryHistory(gd)
  ._expand(ids)`), ``holds`` (``.holds(ids)``), ``independent``
  (``.independent(ids)``) or ``branch`` (`_asked_branch(cd, gd, [])`).
  Inputs: ``a`` the args, ``gd``, ``cd``, ``in`` (stdin, hex, or null),
  ``ids``, ``dl`` (the active budget's deadline's repr, null for no
  budget), ``clock`` (the clock's answers, reprs) and ``sp`` (each
  spawn's outcome in turn: ``["ok", rc, stdout hex, stderr hex]``,
  ``["nf", text]``, ``["to"]``, ``["os", text]`` or ``["v"]``, the last a
  ValueError ``embedded null byte``). Outputs: ``spawn`` (each process
  started: ``[argv, cwd, stdin hex, timeout repr, env pairs]``, with
  ``<devnull>`` for `os.devnull`), ``ans`` (``{"raised": class}``, or the
  answer: stdout hex or null for ``git``; ``[given, full, type]`` triples
  for ``expand``; a sorted list for ``holds``; a sorted list or null for
  ``independent``; ``{"name": hex}``, ``"elsewhere"`` or ``"unsettled"``
  for ``branch``), ``moved`` (unanswered, failed, timed out and missing,
  as they moved), ``log`` (``[level, message]`` pairs) and ``n`` (clock
  reads). The reader is incomplete, holds nothing and resolves nothing.
- ``{"k": "cap", "s": [...]}``: steps of `location.capture` over one
  cache, cleared first, each as ``location_cache.jsonl``'s ``cap`` step;
  an ``un`` entry or ``rec`` of ``{"raise": [class, text]}`` raises that
  exception there, and the step answers ``a`` = ``{"raised": [class,
  text]}``. ``record_working_tree``'s raise is pinned by class alone
  (``{"raised": [class]}``): what the pin record lets out is a
  RecursionError of `json.loads`, whose text follows the interpreter; it
  is scripted as its base class RuntimeError, so no row of this ungated
  file reads as a recursion row.
- ``{"k": "clear", ...}``: `_caches.clear_all()` over a `_CACHE` and an
  `_ABOVE` holding ``before`` entries each; ``after`` their sizes after.
"""

from __future__ import annotations

import json
import logging
import os
import subprocess
import types
from collections.abc import Iterator
from contextlib import contextmanager
from typing import Any
from unittest import mock

from bettermemory import _caches, _git, git_read_budget as grb
from bettermemory import gitconfig, gitobjects, location, location_git

from ._common import ONE_PATH, captured_by, git_answered_by, jsonl

ENVIRON = {
    "PATH": ONE_PATH,
    "GIT_DIR": "/elsewhere/.git",
    "LANG": "C.UTF-8",
    "GIT_OPTIONAL_LOCKS": "1",
    "HOME": "/h",
}

_DEVNULL = "<devnull>"
_FULL = "ab" * 20
_FULL2 = "cd" * 20


class _Capture(logging.Handler):
    def __init__(self) -> None:
        super().__init__(logging.DEBUG)
        self.lines: list[list[str]] = []

    def emit(self, record: logging.LogRecord) -> None:
        self.lines.append([record.levelname, record.getMessage()])


class _Reader:
    """An incomplete reader that holds nothing."""

    def __init__(self, common: str) -> None:
        self.common = common

    complete = False
    name_length = 40

    def has_many(self, shas: Any) -> set[str]:
        return set()

    def resolve(self, prefix: str) -> str | None:
        return None


def _devnull(value: str) -> str:
    return _DEVNULL if value == os.devnull else value


def _question(case: dict[str, Any]) -> Any:
    op = case["op"]
    gd = case.get("gd", "C")
    if op == "git":
        stdin = None if case.get("in") is None else bytes.fromhex(case["in"])
        out = location_git._git(gd, case["a"], stdin)
        return None if out is None else out.hex()
    if op == "branch":
        got = location_git._asked_branch(case["cd"], gd, [])
        if got is gitconfig.UNSETTLED:
            return "unsettled"
        return "elsewhere" if got is None else {"name": got.hex()}
    history = location_git.RepositoryHistory(gd)
    if op == "expand":
        return [[g, f, k] for g, (f, k) in history._expand(case["ids"]).items()]
    if op == "holds":
        return sorted(history.holds(case["ids"]))
    found = history.independent(case["ids"])
    return None if found is None else sorted(found)


def _git_row(case: dict[str, Any]) -> dict[str, Any]:
    clock = [float(c) for c in case.get("clock", [])]
    reads = [0]

    def tick() -> float:
        value = clock[reads[0]]
        reads[0] += 1
        return value

    outcomes = list(case["sp"])
    spawn: list[Any] = []

    def run(command: Any, **kw: Any) -> Any:
        given = kw["input"]
        spawn.append(
            [
                list(command),
                kw["cwd"],
                None if given is None else given.hex(),
                repr(kw["timeout"]),
                [[k, _devnull(v)] for k, v in kw["env"].items()],
            ]
        )
        sp = outcomes.pop(0)
        if sp[0] == "nf":
            raise FileNotFoundError(2, sp[1])
        if sp[0] == "to":
            raise subprocess.TimeoutExpired(command, kw["timeout"])
        if sp[0] == "os":
            raise OSError(13, sp[1])
        if sp[0] == "v":
            raise ValueError("embedded null byte")
        return subprocess.CompletedProcess(
            command, sp[1], bytes.fromhex(sp[2]), bytes.fromhex(sp[3])
        )

    budget = None
    if case.get("dl") is not None:
        budget = grb.ReadBudget(deadline=float(case["dl"]))
    capture = _Capture()
    counts = (
        _git.unanswered_calls,
        _git.failed_calls,
        _git.timed_out_calls,
        _git.missing_calls,
    )
    before = [c() for c in counts]
    token = grb._ACTIVE.set(budget)
    try:
        with (
            captured_by(_git.log, capture, logging.DEBUG),
            git_answered_by(run),
            mock.patch("os.environ", dict(ENVIRON)),
            mock.patch.object(grb, "_clock", tick),
            mock.patch.object(gitobjects, "ObjectReader", _Reader),
        ):
            try:
                ans: Any = _question(case)
            except (grb.ReadDeadline, ValueError) as exc:
                ans = {"raised": type(exc).__name__}
    finally:
        grb._ACTIVE.reset(token)
    assert not outcomes, "a scripted spawn was never made"
    row = {
        "k": "git",
        "a": [],
        "gd": "C",
        "in": None,
        "ids": [],
        "dl": None,
        "clock": [],
        **case,
    }
    row.update(
        spawn=spawn,
        ans=ans,
        moved=[c() - b for c, b in zip(counts, before, strict=True)],
        log=capture.lines,
        n=reads[0],
    )
    return row


def _hex(b: bytes) -> str:
    return b.hex()


def _ok(rc: int = 0, out: bytes = b"", err: bytes = b"") -> list[Any]:
    return ["ok", rc, _hex(out), _hex(err)]


def _git_cases() -> list[dict[str, Any]]:
    c: list[dict[str, Any]] = []
    cat = ["cat-file", "commit", _FULL]

    def git(**kw: Any) -> None:
        c.append({"op": "git", "a": cat, **kw})

    git(sp=[_ok(0, b"tree x\n\xff")])
    git(a=["cat-file", "--batch-check"], **{"in": _hex(b"x\n")}, sp=[_ok(0, b"y\n")])
    git(sp=[_ok(128, b"", b"  fatal: bad object\nsecond line\n")])
    git(sp=[_ok(1, b"", b"\xff\xfe broken\r\n")])
    git(sp=[_ok(-9, b"partial", b"")])
    git(sp=[["nf", "git"]])
    git(sp=[["to"]])
    git(sp=[["os", "denied"]])
    git(sp=[["v"]])
    # The deadline has passed: nothing is started.
    git(dl="5.0", clock=["10.0"], sp=[])
    # Three seconds are left: the call is given them, shared.
    git(dl="13.0", clock=["10.0"], sp=[_ok(0, b"z")])
    # The shared limit runs out while git runs: the deadline is raised.
    git(dl="13.0", clock=["10.0", "13.5"], sp=[["to"]])
    # A shared limit not yet spent: the timeout is logged.
    git(dl="13.0", clock=["10.0", "12.0"], sp=[["to"]])
    git(gd="/r/.git", sp=[["to"]])

    ids = [_FULL, "abcd123", _FULL2]
    told = f"{_FULL} commit 210\nabcd123 missing\n{_FULL2} tree 30\n".encode()
    c.append({"op": "expand", "ids": ids, "sp": [_ok(0, told)]})
    c.append({"op": "expand", "ids": ids, "sp": [_ok(128, b"", b"fatal: x")]})
    c.append({"op": "expand", "ids": ids, "sp": [["nf", "git"]]})
    c.append({"op": "expand", "ids": ids, "dl": "5.0", "clock": ["10.0"], "sp": []})
    c.append({"op": "expand", "ids": ids, "sp": [["v"]]})
    c.append({"op": "holds", "ids": ids, "sp": [_ok(0, told)]})
    c.append({"op": "holds", "ids": ids, "dl": "5.0", "clock": ["10.0"], "sp": []})

    pair = [_FULL2, _FULL.upper()]
    c.append({"op": "independent", "ids": pair, "sp": [_ok(0, f"{_FULL}\n".encode())]})
    c.append({"op": "independent", "ids": pair, "sp": [_ok(0, b"ff\n")]})
    c.append({"op": "independent", "ids": pair, "sp": [_ok(128, b"", b"fatal: y\n")]})
    c.append({"op": "independent", "ids": pair, "sp": [["to"]]})
    c.append({"op": "independent", "ids": pair, "sp": [["nf", "git"]]})
    c.append({"op": "independent", "ids": pair, "sp": [["v"]]})
    c.append(
        {"op": "independent", "ids": pair, "dl": "5.0", "clock": ["10.0"], "sp": []}
    )
    c.append({"op": "independent", "ids": [_FULL], "sp": []})

    def branch(**kw: Any) -> None:
        c.append({"op": "branch", "gd": "/g", "cd": "/c", **kw})

    branch(sp=[_ok(0, b"refs/heads/main\n\n")])
    branch(sp=[_ok(0, b"refs/heads/\n")])
    branch(sp=[_ok(0, b"refs/tags/v1\n")])
    branch(sp=[_ok(1, b"", b"")])
    branch(sp=[_ok(128, b"", b"fatal: not a git repository\n")])
    branch(sp=[["nf", "git"]])
    branch(sp=[["to"]])
    branch(sp=[["v"]])
    branch(dl="5.0", clock=["10.0"], sp=[])
    return c


# ---------------------------------------------------------------------------
# The capture's raise


def _sig(label: str | None) -> tuple[Any, ...] | None:
    if label is None:
        return None
    return ("repo", ("/c", 1, 1), label, ("token", None))


def _capture(cwd: str, spec: dict[str, Any]) -> location.Capture:
    return location.Capture(
        cwd=cwd,
        state="repo",
        detail=spec["tag"],
        kept_apart=spec.get("ka", False),
        git_dir=spec.get("gd"),
        root=spec.get("root"),
    )


def _shown(cap: location.Capture) -> list[Any]:
    return [
        cap.detail,
        cap.token,
        cap.token_written,
        cap.token_status,
        cap.tree_recorded,
    ]


def _cache() -> list[Any]:
    return [
        [k[0], k[1], k[2], e.capture.detail, e.signature[2], e.monotonic, e.wall]
        for k, e in location._CACHE.items()
    ]


_RAISES: dict[str, type[Exception]] = {
    "OverflowError": OverflowError,
    "ValueError": ValueError,
    "RuntimeError": RuntimeError,
}


def _raise(spec: Any) -> None:
    if isinstance(spec, dict) and "raise" in spec:
        cls, *text = spec["raise"]
        raise _RAISES[cls](*text)


class _Stubs:
    def __init__(self) -> None:
        self.step: dict[str, Any] = {}
        self.n = [0, 0, 0, 0, 0]
        self.u: list[list[Any]] = []
        self.wall = 0.0

    def signature(self, cwd: str, *, read_head: bool = False) -> Any:
        i = self.n[0]
        self.n[0] += 1
        return _sig(self.step["sig"][i])

    def monotonic(self) -> float:
        mono, self.wall = self.step["clk"][self.n[1]]
        self.n[1] += 1
        return float(mono)

    def time(self) -> float:
        return float(self.wall)

    def config_unchanged(self, cap: location.Capture) -> bool:
        i = self.n[2]
        self.n[2] += 1
        return bool(self.step["cu"][i])

    def record(self, git_dir: str, tree: str) -> str:
        self.n[3] += 1
        _raise(self.step["rec"])
        return str(self.step["rec"])

    def clear_above(self) -> None:
        self.n[4] += 1

    def uncached(
        self, cwd: str, *, write_token: bool, budget: float, manifest: bool
    ) -> Any:
        i = len(self.u)
        self.u.append([cwd, write_token, budget, manifest])
        spec = self.step["un"][i]
        _raise(spec)
        return _capture(cwd, spec)


@contextmanager
def _stubbed(stubs: _Stubs) -> Iterator[None]:
    clock = types.SimpleNamespace(monotonic=stubs.monotonic, time=stubs.time)
    stand_ins: dict[str, Any] = {
        "signature": stubs.signature,
        "time": clock,
        "_capture_uncached": stubs.uncached,
        "config_unchanged": stubs.config_unchanged,
        "record_working_tree": stubs.record,
        "_clear_above": stubs.clear_above,
    }
    with mock.patch.multiple(location, **stand_ins):
        yield


def _step(stubs: _Stubs, step: dict[str, Any]) -> dict[str, Any]:
    stubs.step = step
    stubs.n = [0, 0, 0, 0, 0]
    stubs.u = []
    out = dict(step)
    try:
        got = location.capture(step.get("cwd", "/w"), write_token=False)
        out["a"] = _shown(got)
    except (OverflowError, ValueError) as exc:
        out["a"] = {"raised": [type(exc).__name__, str(exc)]}
    except RuntimeError as exc:
        out["a"] = {"raised": [type(exc).__name__]}
    out.update(n=stubs.n, u=stubs.u, c=_cache())
    return out


_KEPT = {"tag": "k"}
_APART = {"tag": "apart", "ka": True, "gd": "/g", "root": "/w"}
_OVER = {"raise": ["OverflowError", "Python int too large to convert to C int"]}
_VALUE = {"raise": ["ValueError", "a scripted refusal"]}


def _cap_cases() -> list[list[dict[str, Any]]]:
    kept = {"sig": ["A", "A"], "clk": [[1, 1]], "cu": [], "un": [_KEPT], "rec": "kept"}
    return [
        # No entry: the raise leaves the cache empty.
        [{"sig": ["A"], "clk": [[1, 1]], "cu": [], "un": [_OVER], "rec": "kept"}],
        # A None signature still runs the uncached capture.
        [{"sig": [None], "clk": [[1, 1]], "cu": [], "un": [_VALUE], "rec": "kept"}],
        [
            kept,
            # The signature moved: the uncached capture raises, the entry
            # kept before stays as it was.
            {"sig": ["B"], "clk": [[2, 2]], "cu": [], "un": [_VALUE], "rec": "kept"},
            # Read as the kept entry and fresh: the entry answers.
            {"sig": ["A"], "clk": [[3, 3]], "cu": [True], "un": [], "rec": "kept"},
            # Stale: the uncached capture is asked again, and raises.
            {"sig": ["A"], "clk": [[700, 700]], "cu": [], "un": [_OVER], "rec": "kept"},
            # Its config changed: asked again, and answers; kept anew.
            {
                "sig": ["A", "A"],
                "clk": [[4, 4]],
                "cu": [False],
                "un": [{"tag": "k2"}],
                "rec": "kept",
            },
        ],
        # The record raises after the capture was put.
        [
            {
                "sig": ["A", "A"],
                "clk": [[1, 1]],
                "cu": [],
                "un": [_APART],
                "rec": {"raise": ["RuntimeError", "a scripted raise"]},
            }
        ],
        # "elsewhere": the cwd's entries go, the read again raises.
        [
            {"cwd": "/x", **kept},
            {
                "sig": ["A", "A"],
                "clk": [[1, 1], [2, 2]],
                "cu": [],
                "un": [_APART, _OVER],
                "rec": "elsewhere",
            },
        ],
    ]


def _cap_row(steps: list[dict[str, Any]]) -> dict[str, Any]:
    location._clear_cache()
    stubs = _Stubs()
    with _stubbed(stubs):
        out = [_step(stubs, s) for s in steps]
    location._clear_cache()
    return {"k": "cap", "s": out}


def _clear_row() -> dict[str, Any]:
    location._clear_cache()
    location_git._clear_above()
    entry = location._Entry(_capture("/w", _KEPT), _sig("A"), 1.0, 1.0)  # type: ignore[arg-type]
    for i in range(3):
        location._CACHE[(f"/w{i}", False, True)] = entry
        location_git._ABOVE[f"/w{i}"] = (1.0, 1.0, None)  # type: ignore[assignment]
    before = [len(location._CACHE), len(location_git._ABOVE)]
    _caches.clear_all()
    after = [len(location._CACHE), len(location_git._ABOVE)]
    return {"k": "clear", "before": before, "after": after}


def _file() -> bytes:
    rows: list[dict[str, Any]] = [_git_row(c) for c in _git_cases()]
    rows += [_cap_row(s) for s in _cap_cases()]
    rows.append(_clear_row())
    header = {
        "k": "header",
        "cases": len(rows),
        "environ": [list(p) for p in ENVIRON.items()],
    }
    return jsonl([header, *rows])


def generate() -> dict[str, bytes]:
    return {"location_host.jsonl": _file()}


if __name__ == "__main__":  # pragma: no cover
    print(json.dumps(generate()["location_host.jsonl"].decode()[:200]))
