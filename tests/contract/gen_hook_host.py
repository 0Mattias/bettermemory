"""Fixtures: the hooks' and recall's capture and recorder bound to the
host (``hook_host.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/hook_host.rs``. This pins
`hook._origin_for(cwd)` and `origin.capture_caller(cwd)` over
`origin.capture`'s reads scripted as ``gen_handler_host`` scripts them;
the rows a real `events.Recorder(store=, session_id=, enabled=,
worktree_root=, triggered_from=)` writes into a store double whose
`record_event` logs each call and raises `sqlite3.OperationalError('database
is locked')` on a chosen row; and `recall_settle.settle_shown`,
`settle_unused` and `review_unanswered` over ``gen_recall_settle``'s fakes
with that recorder, a raise of a row passing up with no later row.

A capture row is ``{"k": "hook" | "caller", "n": name, "s": [step, ...],
"o": [outcome, ...]}`` as in ``handler_host.jsonl`` (`hook._origin_for`
or `origin.capture_caller`, the step's ``cwd`` or null), each step over
the same cache. An outcome's raise is ``[class, text]``; the text is null
for a class whose text follows the host (``host_text``) or for a variant
whose text follows the Python release (``release_text``): an outcome row,
the class being what a hook's output carries.

A recorder row is ``{"k": "recorder", "n": name, "x": {...}, "o": {...}}``.
``x`` holds the recorder's ``own`` root, ``enabled``, ``tf`` (its
``triggered_from``), the capture script's keys (``decl``, ``err``, ...),
``fail`` (``[kind, nth]``: the store raises on the nth call of that kind),
``suppressed`` and ``calls``, each ``[kind, [[field, value], ...]]``. The calls
run in order until one raises (the reference's raise leaves the caller).
``o`` holds ``results`` (null for each call that returned, the raise of
the one that raised), ``rows`` (each `record_event` call as ``[kind,
{"d": [[keyword, value], ...]}]``), ``warnings`` (the
``bettermemory.events`` messages), ``args`` and ``calls`` (the captures'
calls and reads, as in ``handler_host.jsonl``).

A settle row is ``{"k": "shown" | "unused" | "review", "n": name, "c":
case, "x": {"fail", "tel", "wt", "tf"}, "log": [...], "o": answer,
"warnings": [...]}``: ``c`` is a ``gen_recall_settle`` case, ``log`` its
fakes' log with each `record_event` call as ``["rev", kind, {"d": ...}]``,
``o`` the ids answered or ``{"raise": [class, text]}``.
"""

from __future__ import annotations

import contextvars
import logging
import sqlite3
from pathlib import PurePosixPath
from typing import Any
from unittest import mock

from bettermemory import events, hook, origin, recall_settle, review

from . import gen_handler_host as hh
from . import gen_recall_settle as rs
from ._common import jsonl

#: The text of the store double's raise.
LOCKED = "database is locked"
#: A measurement kind (`events.row_class`).
MEASURE = "tool_latency"
#: Classes whose text follows the interpreter (a keyword binding's
#: TypeError names the callable as the release spells it).
CLASS_ONLY = frozenset({"TypeError"})

_DECL = ["/w/ws", "env"]
_REPO = {"remote": ["https://h/o/r", [], False], "branch": "main"}


def _raised(exc: BaseException, variant: str | None) -> list[Any]:
    name = type(exc).__name__
    plain = name in hh.HOST_TEXT or name in CLASS_ONLY or variant in hh.RELEASE_TEXT
    return [name, None if plain else str(exc)]


def _variant(script: dict[str, Any]) -> str | None:
    err = script.get("err")
    return None if err is None else err[1]


def _capture_step(kind: str, step: dict[str, Any]) -> dict[str, Any]:
    script = {**hh.DEFAULTS, **step}
    log: list[Any] = []
    args: list[Any] = []
    out: dict[str, Any] = {}
    stack, handlers, declared = hh._patches(script, log, args)
    with stack, handlers, declared:
        cwd = step.get("cwd")
        path = None if cwd is None else PurePosixPath(cwd)
        try:
            if kind == "hook":
                found = hook._origin_for(path)  # type: ignore[arg-type]
            else:
                found = origin.capture_caller(path)  # type: ignore[arg-type]
            out["origin"] = hh._origin(found)
        except Exception as exc:  # noqa: BLE001 - the row records what was raised
            out["raise"] = _raised(exc, _variant(script))
    return {"args": args, "calls": log, **out}


def _capture_row(kind: str, name: str, steps: list[dict[str, Any]]) -> dict[str, Any]:
    def run() -> list[Any]:
        origin._clear_origin_cache()
        return [_capture_step(kind, step) for step in steps]

    outcomes = contextvars.Context().run(run)
    origin._clear_origin_cache()
    return {"k": kind, "n": name, "s": steps, "o": outcomes}


def _capture_rows() -> list[dict[str, Any]]:
    rows = [
        _capture_row("hook", "no cwd and no declaration: the process directory", [{}]),
        _capture_row(
            "hook", "no cwd: the declared workspace", [{"decl": _DECL, **_REPO}]
        ),
        _capture_row(
            "hook",
            "a posted cwd beside a declaration: the cwd, labelled process-cwd",
            [{"cwd": "/w/posted", "decl": _DECL, **_REPO}],
        ),
        _capture_row(
            "hook",
            "a posted cwd past the basic plane, its remote and branch past ASCII",
            [
                {
                    "cwd": "/w/\U0001f600",
                    "remote": ["https://h/\u00f6/r", [], False],
                    "branch": "gr\u00fcn",
                }
            ],
        ),
        _capture_row(
            "hook",
            "a posted cwd outside any repository",
            [{"cwd": "/w/out", "root": [None, False, None]}],
        ),
        _capture_row(
            "hook",
            "the process cache: the same cwd twice, the second runs no probe",
            [{"cwd": "/w/posted", **_REPO}, {"cwd": "/w/posted", **_REPO}],
        ),
        _capture_row(
            "hook",
            "an indeterminate root is never kept",
            [{"cwd": "/w/i", "root": [None, True, None]}] * 2,
        ),
        _capture_row(
            "caller",
            "capture_caller: the declaration, then a posted cwd, then none",
            [{"decl": _DECL}, {"cwd": "/w/posted", "decl": _DECL}, {}],
        ),
    ]
    for variant in hh.VARIANTS:
        read = "decl" if variant.startswith("Declaration.") else "root"
        rows.append(
            _capture_row(
                "hook",
                f"no cwd: {read} raising {variant}",
                [{"decl": _DECL, "err": [read, variant]}],
            )
        )
        if read == "root":
            rows.append(
                _capture_row(
                    "hook",
                    f"a posted cwd: root raising {variant}",
                    [{"cwd": "/w/posted", "err": ["root", variant]}],
                )
            )
    for read in ("remote", "branch"):
        rows.append(
            _capture_row(
                "hook",
                f"a posted cwd: {read} raising Run.ReadDeadline",
                [{"cwd": "/w/posted", **_REPO, "err": [read, "Run.ReadDeadline"]}],
            )
        )
    return rows


class _Store:
    """`Store.record_event` as the recorder calls it: each call logged,
    the ``fail`` call raising ``sqlite3.OperationalError``."""

    def __init__(self, fail: list[Any] | None, log: list[Any], tag: str) -> None:
        self.fail = fail
        self.log = log
        self.tag = tag
        self.seen: dict[str, int] = {}

    def record_event(self, kind: str, **kw: Any) -> None:
        self.log.append([self.tag, kind, dict(kw)] if self.tag else [kind, dict(kw)])
        self.seen[kind] = self.seen.get(kind, 0) + 1
        if self.fail is not None and self.fail == [kind, self.seen[kind]]:
            raise sqlite3.OperationalError(LOCKED)


class _Warnings(logging.Handler):
    def __init__(self) -> None:
        super().__init__(logging.DEBUG)
        self.said: list[list[str | None]] = []

    def emit(self, record: logging.LogRecord) -> None:
        # ``[prefix, text]``: the message is the prefix and the raise's
        # text; the text null for a class whose text follows the release.
        exc = record.args[-1] if isinstance(record.args, tuple) else None
        said = record.getMessage()
        if not isinstance(exc, BaseException):
            self.said.append([said, None])
            return
        text = str(exc)
        assert said.endswith(text)
        prefix = said[: len(said) - len(text)]
        self.said.append([prefix, None if type(exc).__name__ in CLASS_ONLY else text])


def _with_warnings(body: Any) -> tuple[Any, list[list[str | None]]]:
    handler = _Warnings()
    logger = logging.getLogger("bettermemory.events")
    held = (logger.level, logger.propagate)
    logger.addHandler(handler)
    logger.setLevel(logging.DEBUG)
    logger.propagate = False
    try:
        return body(), handler.said
    finally:
        logger.removeHandler(handler)
        logger.setLevel(held[0])
        logger.propagate = held[1]


def _recorder_row(name: str, x: dict[str, Any]) -> dict[str, Any]:
    def run() -> dict[str, Any]:
        origin._clear_origin_cache()
        script = {
            **hh.DEFAULTS,
            **{k: v for k, v in x.items() if k in hh.DEFAULTS or k == "err"},
        }
        reads: list[Any] = []
        args: list[Any] = []
        rows: list[Any] = []
        results: list[Any] = []
        recorder = events.Recorder(
            store=_Store(x.get("fail"), rows, ""),  # type: ignore[arg-type]
            session_id="S",
            enabled=x.get("enabled", True),
            worktree_root=x.get("own"),
            triggered_from=x.get("tf", ""),
        )
        stack, handlers, declared = hh._patches(script, reads, args)

        def calls() -> None:
            for kind, fields in x["calls"]:
                try:
                    recorder.record(kind, **dict(fields))
                except Exception as exc:  # noqa: BLE001 - the row records the raise
                    results.append(_raised(exc, _variant(script)))
                    return
                results.append(None)

        def body() -> None:
            with stack, handlers, declared:
                if x.get("suppressed"):
                    with events.suppressed():
                        calls()
                else:
                    calls()

        _, said = _with_warnings(body)
        return {
            "results": results,
            "rows": rs._plain(rows),
            "warnings": said,
            "args": args,
            "calls": reads,
        }

    out = contextvars.Context().run(run)
    origin._clear_origin_cache()
    return {"k": "recorder", "n": name, "x": x, "o": out}


_USE = ["use", [["ids", ["m1"]], ["outcome", "applied"], ["surface", "brief"]]]
#: A measurement row: a kind `events.STATE_FIELDS` does not name.
_SEARCH = [MEASURE, [["query", "q"], ["hits", 3]]]
_AUDIT = [
    "turn_audited",
    [["session_id", "S"], ["probe_mode", "hybrid"], ["miss", False]],
]


def _recorder_rows() -> list[dict[str, Any]]:
    return [
        _recorder_row(
            "a state and a measurement row", {"own": "/w/own", "calls": [_USE, _SEARCH]}
        ),
        _recorder_row(
            "telemetry off: the state row keeps its readers' fields, no measurement",
            {"own": "/w/own", "enabled": False, "calls": [_USE, _SEARCH, _AUDIT]},
        ),
        _recorder_row(
            "triggered_from stamped, a field of the same name kept",
            {
                "tf": "session_hook",
                "calls": [
                    _USE,
                    ["use", [["ids", ["m2"]], ["triggered_from", "stop_hook"]]],
                ],
            },
        ),
        _recorder_row(
            "a given worktree_root and session win",
            {
                "own": "/w/own",
                "decl": _DECL,
                "calls": [
                    [
                        "use",
                        [
                            ["ids", ["m1"]],
                            ["worktree_root", "/w/given"],
                            ["session", "T"],
                        ],
                    ]
                ],
            },
        ),
        _recorder_row(
            "a declaration: every row stamped with the captured root",
            {"own": "/w/own", "decl": _DECL, **_REPO, "calls": [_USE, _SEARCH, _AUDIT]},
        ),
        _recorder_row(
            "a declaration outside any repository: no root stamped",
            {
                "own": "/w/own",
                "decl": _DECL,
                "root": [None, False, None],
                "calls": [_USE],
            },
        ),
        _recorder_row(
            "the store locked on a state row: warned, raised, nothing after",
            {"own": "/w/own", "fail": ["use", 2], "calls": [_USE, _USE, _SEARCH, _USE]},
        ),
        _recorder_row(
            "the store locked on a measurement row: warned and swallowed",
            {"own": "/w/own", "fail": [MEASURE, 1], "calls": [_SEARCH, _USE, _SEARCH]},
        ),
        _recorder_row(
            "the declaration raising on a state row",
            {
                "own": "/w/own",
                "err": ["decl", "Declaration.RuntimeError"],
                "calls": [_USE, _SEARCH],
            },
        ),
        _recorder_row(
            "the declaration raising on a measurement row",
            {
                "own": "/w/own",
                "err": ["decl", "Declaration.RuntimeError"],
                "calls": [_SEARCH, _USE],
            },
        ),
        _recorder_row(
            "the capture raising on a state row",
            {
                "own": "/w/own",
                "decl": _DECL,
                "err": ["root", "Run.ReadDeadline"],
                "calls": [_AUDIT, _USE],
            },
        ),
        _recorder_row(
            "the capture raising on a measurement row, telemetry on",
            {
                "own": "/w/own",
                "decl": _DECL,
                "err": ["root", "Files.Os.PermissionError"],
                "calls": [_SEARCH, _USE],
            },
        ),
        _recorder_row(
            "a measurement row with telemetry off reads no declaration",
            {
                "own": "/w/own",
                "enabled": False,
                "err": ["decl", "Declaration.RuntimeError"],
                "calls": [_SEARCH, _USE],
            },
        ),
        _recorder_row(
            "suppressed: nothing written, the declaration not read",
            {
                "own": "/w/own",
                "suppressed": True,
                "err": ["decl", "Declaration.RuntimeError"],
                "fail": ["use", 1],
                "calls": [_USE, _SEARCH, _AUDIT],
            },
        ),
        _recorder_row(
            "a keyword bound twice: kind",
            {"own": "/w/own", "calls": [_USE, ["use", [["kind", "x"]]], _USE]},
        ),
        _recorder_row(
            "a keyword bound twice: best_effort on a state row",
            {"own": "/w/own", "calls": [["use", [["best_effort", True]]], _USE]},
        ),
        _recorder_row(
            "a keyword bound twice under suppression still raises",
            {"suppressed": True, "calls": [[MEASURE, [["self", 1]]], _USE]},
        ),
    ]


class _Fakes(rs._Fakes):
    """``gen_recall_settle``'s fakes, with `record_event` logged into the
    same log and raising on the ``fail`` call."""

    def __init__(self, case: dict[str, Any], fail: list[Any] | None) -> None:
        super().__init__(case)
        self._store = _Store(fail, self.log, "rev")

    def record_event(self, kind: str, **kw: Any) -> None:
        self._store.record_event(kind, **kw)


def _settle_row(
    kind: str, name: str, case: dict[str, Any], x: dict[str, Any]
) -> dict[str, Any]:
    def run() -> Any:
        f = _Fakes(case, x.get("fail"))
        now = rs._dt(case.get("now", rs.T))
        script = dict(hh.DEFAULTS)

        def recorder(**kw: Any) -> events.Recorder:
            f.log.append(
                [
                    "recorder",
                    kw["session_id"],
                    kw["enabled"],
                    kw["worktree_root"],
                    kw["triggered_from"],
                ]
            )
            return events.Recorder(**kw)

        own = events.Recorder(
            store=f,  # type: ignore[arg-type]
            session_id=case.get("sid", "S"),
            enabled=x.get("tel", True),
            worktree_root=x.get("wt"),
            triggered_from=x.get("tf", ""),
        )

        def call() -> Any:
            if kind == "shown":
                return recall_settle.settle_shown(
                    store=f,  # type: ignore[arg-type]
                    recorder=own,
                    state=f,  # type: ignore[arg-type]
                    session_id=case.get("sid", "S"),
                    assistant_response=case.get("reply", rs.REPLY),
                    sessions=case.get("ss", []),
                    harness=case.get("h"),
                    exclude=case.get("ex", ()),
                    prompt_id=case.get("pid"),
                    client_model=case.get("cm"),
                    now=now,
                )
            if kind == "unused":
                with (
                    mock.patch.object(recall_settle, "Recorder", recorder),
                    mock.patch.object(recall_settle, "joined_sessions", f.joined),
                ):
                    return recall_settle.settle_unused(
                        store=f,  # type: ignore[arg-type]
                        state=f,  # type: ignore[arg-type]
                        key=tuple(case.get("key", ["claude-code", "S"])),
                        now=now,
                        worktree_root=x.get("wt"),
                        triggered_from=x.get("tf", "stop_hook"),
                        telemetry=x.get("tel", True),
                    )
            with mock.patch.object(review, "find_chain", f.find_chain):
                return recall_settle.review_unanswered(
                    store=f,  # type: ignore[arg-type]
                    recorder=own,
                    state=f,  # type: ignore[arg-type]
                    session_id=case.get("sid", "S"),
                    sessions=set(case.get("ss", ["S"])),
                    since=rs._dt(case.get("since", rs.T)),
                    harness=case.get("h"),
                    now=now,
                )

        def body() -> Any:
            stack, handlers, declared = hh._patches(script, [], [])
            with stack, handlers, declared:
                try:
                    return rs._plain(call())
                except Exception as exc:  # noqa: BLE001 - the row records the raise
                    return {"raise": _raised(exc, None)}

        answer, said = _with_warnings(body)
        return answer, rs._plain(f.log), said

    answer, log, said = contextvars.Context().run(run)
    return {
        "k": kind,
        "n": name,
        "c": case,
        "x": x,
        "log": log,
        "o": answer,
        "warnings": said,
    }


def _settle_rows() -> list[dict[str, Any]]:
    by = {"m1": ["brief", "E1"], "m2": ["recall", None], "m3": ["recall", "E3"]}
    bodies = {"m1": rs.BODY, "m2": rs.BODY, "m3": rs.BODY}
    shown = {"seg": {"at": rs.T, "n": 4, "by": by}, "bodies": bodies, "pid": "P1"}
    closed = {
        "closed": {
            "at": rs.T,
            "n": 2,
            "by": {**by, "m4": ["brief", None]},
            "settled": ["m4"],
        }
    }
    review_case = {
        "ev": [
            {
                "kind": review.REVIEW_ISSUED,
                "ts": rs._ts(5),
                "session": "S",
                "review_id": rs.ULID_A,
            }
        ]
    }
    return [
        _settle_row("shown", "every use row written, the ids noted", shown, {}),
        _settle_row(
            "shown",
            "the first use row raising: nothing after",
            shown,
            {"fail": ["use", 1]},
        ),
        _settle_row(
            "shown",
            "the second use row raising: one row, nothing noted",
            shown,
            {"fail": ["use", 2]},
        ),
        _settle_row(
            "shown",
            "telemetry off, a root: the third use row raising",
            shown,
            {"fail": ["use", 3], "tel": False, "wt": "/w/r"},
        ),
        _settle_row("unused", "every unused row written", closed, {"wt": "/w/r"}),
        _settle_row(
            "unused",
            "the second unused row raising: nothing after",
            closed,
            {"fail": ["use", 2]},
        ),
        _settle_row(
            "unused",
            "telemetry off: the first unused row raising",
            closed,
            {"fail": ["use", 1], "tel": False, "tf": "prompt_hook"},
        ),
        _settle_row(
            "review", "the review row written, its roots noted", review_case, {}
        ),
        _settle_row(
            "review",
            "the review row raising: its roots not noted",
            review_case,
            {"fail": ["review_unanswered", 1]},
        ),
    ]


def generate() -> dict[str, bytes]:
    assert events.row_class(MEASURE) is events.RowClass.MEASUREMENT
    assert events.row_class("use") is events.RowClass.STATE
    rows = [*_capture_rows(), *_recorder_rows(), *_settle_rows()]
    header = {
        "fixture": "hook_host",
        "rows": len(rows),
        "defaults": hh.DEFAULTS,
        "variants": sorted(hh.VARIANTS),
        "host_text": sorted(hh.HOST_TEXT),
        "release_text": sorted(hh.RELEASE_TEXT),
        "class_only": sorted(CLASS_ONLY),
        "locked": LOCKED,
        "measure": MEASURE,
    }
    return {"hook_host.jsonl": jsonl([header, *rows])}
