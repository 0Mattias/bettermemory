"""Fixtures: the capture half of the handlers' host binding
(``handler_host.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/handler_host.rs``. This pins
`_handlers.capture_origin()` (`origin.capture` with no arguments),
`origin.capture_caller(cwd)` and `events.Recorder.worktree_for_request`
over `origin.capture`'s reads scripted as ``gen_origin_capture`` scripts
them, and the class and text of each raise a capture lets out.

Nothing runs: `identity.workspace_declaration`, `origin._resolved`,
`time.monotonic`, `time.time`, `_capture_signature`,
`_probe_worktree_root`, `_git_remote_url_and_alternates`, `_git_branch`
and `_UNANSWERED.count` answer as the step says, and each read but the
clocks and the count is logged in order. `_resolved` answers a
`PurePosixPath` of the directory it is given, else of ``pcwd``, so every
path is spelled alike on every host. The cache is the real
`_ORIGIN_CACHE`, cleared before each row; `_register_caller_alternates`
is a no-op, so no registration outlives the row. `origin.capture` is
wrapped, on `origin` and on `_handlers`, to log the arguments it is
called with.

A row is ``{"k": kind, "n": name, "s": [step, ...], "o": [outcome,
...]}`` over one cache, its kind ``origin`` (`_handlers.capture_origin()`),
``caller`` (`origin.capture_caller(cwd)`, the step's ``cwd`` or null) or
``recorder``. A step's keys, each optional (the header's ``defaults``
give the rest): ``decl``, what `workspace_declaration` answers (null or
``[path, source]``); ``pcwd``; ``sig``, the signature's token;
``root``, ``[root, indeterminate, refusal]`` (``"@"`` for the probed
directory); ``remote``, ``[repo, alternates, unread]``; ``branch``;
``err``, ``[read, variant]``: the read (``decl``, ``sig``, ``root``,
``remote`` or ``branch``) raises what the reference raises where the
native build's error is ``variant`` (`VARIANTS`). A recorder step has
``own``, the recorder's own ``worktree_root``, and ``record``: true to
ask `record` of the measurement kind ``KIND`` in place of
`worktree_for_request`.

An outcome holds ``args``, each call of `origin.capture` as ``[cwd,
source]``; ``calls``, the reads in order; and ``origin``, ``[cwd, repo,
branch, worktree_root, source, indeterminate]``, or for a recorder step
``answer`` (what `worktree_for_request` answered, or the fields of the
row `record` wrote), or ``raise``, ``[class, text]``. The text is null
where it follows the host (an OSError's ``strerror``): such a class
reaches a tool by class alone, and the native build does not carry its
text (the outcome rows of the unit rule). The classes a capture passes
through by name (a pin record's RecursionError out of discovery or the
signature) are pinned by ``handler_host_kills``, not here: a
RecursionError row in an ungated file is refused by the golden guard.
The rows whose raise holds `os.lstat`'s text for a NUL, which the
release words, go to ``handler_host_python.jsonl`` (`generate_python`).
"""

from __future__ import annotations

import contextvars
import errno
import os
import types
from pathlib import PurePosixPath
from typing import Any, Callable
from unittest import mock

from bettermemory import _handlers, events, git_read_budget, identity, origin

from ._common import jsonl

DEFAULTS: dict[str, Any] = {
    "decl": None,
    "pcwd": "/w/proc",
    "sig": "s",
    "root": ["@", False, None],
    "remote": [None, [], False],
    "branch": None,
}

#: The measurement kind a recorder step records.
KIND = "search"

#: Classes whose text follows the host: the row keeps the class alone.
HOST_TEXT = frozenset({"PermissionError"})


def _nul_lstat() -> BaseException:
    """What `os.lstat` raises for a path holding a NUL, the reference's
    own exception."""
    try:
        os.lstat("/w/\x00")
    except ValueError as exc:
        return exc
    raise AssertionError("os.lstat took a NUL")


#: The native build's error variant, and what the reference raises where
#: the native build answers it.
VARIANTS: dict[str, Callable[[], BaseException]] = {
    "Declaration.RuntimeError": lambda: RuntimeError(
        "Could not determine home directory."
    ),
    "Run.ReadDeadline": git_read_budget.ReadDeadline,
    "Run.AssertionError": AssertionError,
    "Files.Value": _nul_lstat,
    "Files.Os.PermissionError": lambda: PermissionError(
        errno.EACCES, os.strerror(errno.EACCES), "/w/r/.git"
    ),
    "Resolve.Value": _nul_lstat,
    "RefusedRoot.Value": _nul_lstat,
}

_CAPTURE = origin.capture


def _raise(script: dict[str, Any], read: str) -> None:
    err = script.get("err")
    if err is not None and err[0] == read:
        raise VARIANTS[err[1]]()


def _origin(found: origin.Origin) -> list[Any]:
    return [
        found.cwd,
        found.repo,
        found.branch,
        found.worktree_root,
        found.source,
        found._git_indeterminate,
    ]


def _raised(exc: BaseException) -> list[Any]:
    name = type(exc).__name__
    return [name, None if name in HOST_TEXT else str(exc)]


class _Count:
    count = 0


def _patches(script: dict[str, Any], log: list[Any], args: list[Any]) -> Any:
    def declaration() -> tuple[PurePosixPath, str] | None:
        log.append(["decl"])
        _raise(script, "decl")
        decl = script["decl"]
        if decl is None:
            return None
        return PurePosixPath(decl[0]), decl[1]

    def resolved(cwd: Any) -> PurePosixPath:
        path = script["pcwd"] if cwd is None else str(cwd)
        log.append(["resolved", path])
        return PurePosixPath(path)

    def signature(start: Any, *, reuse: bool = False) -> tuple[str, str]:
        log.append(["sig", reuse])
        _raise(script, "sig")
        return ("sig", script["sig"])

    def root(cwd: Any) -> tuple[str | None, bool, str | None]:
        log.append(["root"])
        _raise(script, "root")
        answer = script["root"]
        return (str(cwd) if answer[0] == "@" else answer[0], answer[1], answer[2])

    def remote(cwd: Any) -> tuple[str | None, tuple[str, ...], bool]:
        log.append(["remote"])
        _raise(script, "remote")
        repo, alternates, unread = script["remote"]
        return repo, tuple(alternates), unread

    def branch(cwd: Any) -> str | None:
        log.append(["branch"])
        _raise(script, "branch")
        return script["branch"]

    def capture(cwd: Any = None, *, source: str | None = None) -> origin.Origin:
        args.append([None if cwd is None else str(cwd), source])
        return _CAPTURE(cwd, source=source)

    return (
        mock.patch.multiple(
            origin,
            capture=capture,
            _resolved=resolved,
            time=types.SimpleNamespace(monotonic=lambda: 100.0, time=lambda: 1000.0),
            _capture_signature=signature,
            _probe_worktree_root=root,
            _git_remote_url_and_alternates=remote,
            _git_branch=branch,
            _register_caller_alternates=lambda repo, alternates: None,
            _UNANSWERED=_Count(),
        ),
        mock.patch.object(_handlers, "capture_origin", capture),
        mock.patch.object(identity, "workspace_declaration", declaration),
    )


class _Sink:
    def __init__(self) -> None:
        self.rows: list[Any] = []

    def record_event(self, kind: str, **kw: Any) -> None:
        self.rows.append(kw.get("worktree_root"))


def _step(kind: str, step: dict[str, Any]) -> dict[str, Any]:
    script = {**DEFAULTS, **step}
    log: list[Any] = []
    args: list[Any] = []
    out: dict[str, Any] = {}
    stack, handlers, declared = _patches(script, log, args)
    with stack, handlers, declared:
        try:
            if kind == "origin":
                out["origin"] = _origin(_handlers.capture_origin())
            elif kind == "caller":
                cwd = step.get("cwd")
                found = origin.capture_caller(
                    None if cwd is None else PurePosixPath(cwd)  # type: ignore[arg-type]
                )
                out["origin"] = _origin(found)
            else:
                sink = _Sink()
                recorder = events.Recorder(
                    store=sink,  # type: ignore[arg-type]
                    session_id="s",
                    worktree_root=step.get("own"),
                )
                if step.get("record"):
                    recorder.record(KIND, query="q")
                    out["answer"] = sink.rows
                else:
                    out["answer"] = recorder.worktree_for_request()
        except Exception as exc:  # noqa: BLE001 - the row records what was raised
            out["raise"] = _raised(exc)
    return {"args": args, "calls": log, **out}


def _row(kind: str, name: str, steps: list[dict[str, Any]]) -> dict[str, Any]:
    def run() -> list[Any]:
        origin._clear_origin_cache()
        return [_step(kind, step) for step in steps]

    outcomes = contextvars.Context().run(run)
    origin._clear_origin_cache()
    return {"k": kind, "n": name, "s": steps, "o": outcomes}


_DECL = ["/w/ws", "env"]
_REPO = {"remote": ["https://h/o/r", [], False], "branch": "main"}


def _rows() -> list[dict[str, Any]]:
    rows = [
        _row("origin", "no declaration: the process directory", [{}]),
        _row("origin", "a declared workspace", [{"decl": _DECL, **_REPO}]),
        _row(
            "origin",
            "a declared workspace by header",
            [{"decl": ["/w/hd", "header"], "root": [None, False, None]}],
        ),
        _row(
            "origin",
            "the process cache: a miss kept, then a hit that runs no probe",
            [{"decl": _DECL, **_REPO}, {"decl": _DECL, **_REPO}],
        ),
        _row(
            "origin",
            "the cache is keyed by directory: a declaration, then the process cwd",
            [{"decl": _DECL}, {}],
        ),
        _row(
            "origin",
            "an indeterminate root is never kept",
            [{"root": [None, True, None]}, {"root": [None, True, None]}],
        ),
        _row(
            "origin",
            "a declared workspace, its branch and its remote past ASCII",
            [
                {
                    "decl": ["/w/\U0001f600", "env"],
                    "remote": ["https://h/\u00f6/r", [], False],
                    "branch": "gr\u00fcn",
                }
            ],
        ),
        _row(
            "caller",
            "capture_caller of no cwd: capture() with the declaration",
            [{"decl": _DECL}],
        ),
        _row(
            "caller",
            "capture_caller of no cwd and no declaration",
            [{}],
        ),
        _row(
            "caller",
            "capture_caller of a cwd: no declaration read, the process cwd's source",
            [{"cwd": "/w/posted", "decl": _DECL, **_REPO}],
        ),
        _row(
            "recorder",
            "no declaration: the recorder's own root, no capture",
            [{"own": "/w/own"}],
        ),
        _row(
            "recorder",
            "no declaration and no root of its own",
            [{}],
        ),
        _row(
            "recorder",
            "a declaration: the captured root",
            [{"own": "/w/own", "decl": _DECL}],
        ),
        _row(
            "recorder",
            "a declaration past the basic plane: the captured root",
            [{"own": "/w/own", "decl": ["/w/\U0001f600", "env"]}],
        ),
        _row(
            "recorder",
            "a declaration outside any repository: None",
            [{"own": "/w/own", "decl": _DECL, "root": [None, False, None]}],
        ),
        _row(
            "recorder",
            "a measurement row stamped with the captured root",
            [{"own": "/w/own", "decl": _DECL, "record": True}],
        ),
        _row(
            "recorder",
            "a measurement row with no declaration: the recorder's own root",
            [{"own": "/w/own", "record": True}],
        ),
        _row(
            "recorder",
            "the capture raising during a measurement row's record",
            [
                {
                    "own": "/w/own",
                    "decl": _DECL,
                    "record": True,
                    "err": ["root", "Run.ReadDeadline"],
                }
            ],
        ),
        _row(
            "recorder",
            "the declaration raising in worktree_for_request",
            [{"own": "/w/own", "err": ["decl", "Declaration.RuntimeError"]}],
        ),
    ]
    for variant in VARIANTS:
        read = "decl" if variant.startswith("Declaration.") else "root"
        rows.append(
            _row(
                "origin",
                f"{read} raising {variant}",
                [{"decl": _DECL, "err": [read, variant]}],
            )
        )
    for read in ("remote", "branch"):
        rows.append(
            _row(
                "origin",
                f"{read} raising Run.ReadDeadline",
                [{"decl": _DECL, **_REPO, "err": [read, "Run.ReadDeadline"]}],
            )
        )
    rows.append(
        _row(
            "caller",
            "capture_caller of a cwd: the root raising Files.Value",
            [{"cwd": "/w/posted", "err": ["root", "Files.Value"]}],
        )
    )
    return rows


#: The variants whose text is `os.lstat`'s for a NUL, which the release
#: words: "lstat: embedded null character in path" under 3.13 and 3.14,
#: "embedded null byte" under 3.11 (battery of 2026-12-09).
RELEASE_TEXT = frozenset({"Files.Value", "Resolve.Value", "RefusedRoot.Value"})


def _by_release(row: dict[str, Any]) -> bool:
    return any(step.get("err", [None, None])[1] in RELEASE_TEXT for step in row["s"])


def _file(fixture: str, rows: list[dict[str, Any]]) -> bytes:
    header = {
        "fixture": fixture,
        "rows": len(rows),
        "defaults": DEFAULTS,
        "kind": KIND,
        "variants": sorted(VARIANTS),
        "host_text": sorted(HOST_TEXT),
    }
    return jsonl([header, *rows])


def generate() -> dict[str, bytes]:
    rows = [row for row in _rows() if not _by_release(row)]
    return {"handler_host.jsonl": _file("handler_host", rows)}


def generate_python() -> dict[str, bytes]:
    """The rows whose raise holds `os.lstat`'s text for a NUL, which
    follows the Python release (``PYTHON_GATED``)."""
    rows = [row for row in _rows() if _by_release(row)]
    return {"handler_host_python.jsonl": _file("handler_host_python", rows)}
