"""Fixtures: `bettermemory eval`'s parser, flag checks and window plan
(``cli/eval.py``: `add_subparser`, `_reject_eval_flags` and `_cli_eval`
up to the store's open), run as the reference's ``main`` runs it
(``cli_eval.jsonl``, ``cli_eval_python.jsonl``).

The native build reproduces them in ``cli::eval`` and is held to these
files. Every row runs `bettermemory.cli.main` with ``sys.argv`` set,
both streams captured, the clock `_cli_eval` reads fixed at `NOW`
(`cli.eval`'s ``datetime`` replaced by a stand-in whose ``now`` answers
it and whose ``isinstance`` check is the real class's), `cli_context`
replaced by one that records the open and the five runners by ones that
record the arguments they were called with: that call is the plan.

A plan row holds ``mode`` (the runner called) and ``call``: ``since``
(the span in microseconds, or null), the bounds of rate mode
(``{"span": us}``, ``{"at": isoformat}`` or null), integers as their
decimal text, and texts through `text_field`.

``cli_eval.jsonl`` (not gated, ASCII) holds the plans of accepted
argvs, every ``--since`` and ``--until`` form `parse_window_bound` reads
away from `fromisoformat`'s edges, and each refusal by its exit status
and its kind alone (the refusal it is, ``window`` for a bound
`parse_window_bound` refuses, ``argument`` for an `argparse` refusal of
one argument, ``unrecognized`` for leftovers), so the refusal order is
pinned under every release.

``cli_eval_python.jsonl`` (gated on the Python release, written under
3.13.13 alone, a declined header elsewhere) holds whole outcomes:
``eval --help`` at the formatter widths 78 and 510 (``COLUMNS`` 80 and
512), each refusal's stderr, ``type=int`` over the texts `int()` reads
or refuses (whitespace, underscores, a full-width digit, 4,300 and
4,301 digits), and ``--since`` and ``--until`` bounds at
`fromisoformat`'s edges. `argparse` words and wraps its usage by the
release, and the edges of `fromisoformat` and `int()`'s digit-limit
text follow it too (as ``eval_model_python.jsonl`` records).
"""

from __future__ import annotations

import contextlib
import io
import os
import sys
from datetime import UTC, datetime, timedelta
from typing import Any
from unittest.mock import patch

from bettermemory import cli
from bettermemory.cli import eval as eval_cmd

from ._common import jsonl, text_field

REPRODUCES = "3.13.13"
#: The clock `_cli_eval` reads.
NOW = datetime(2026, 11, 15, 12, 0, 0, 123456, tzinfo=UTC)
#: The formatter widths: ``COLUMNS`` less 2.
WIDTHS = (78, 510)

_MESSAGES = {
    "--report cannot be combined with --tool-usage, --threshold-sweep, "
    "--widening-preview, or --detail (the report already composes the "
    "relevant rollups)": "report_mode",
    "--report emits markdown, not JSON; --json only applies to the other "
    "modes": "report_json",
    "--output only applies to --report": "output",
    "--tool-usage, --threshold-sweep, and --widening-preview are mutually "
    "exclusive": "modes",
    "--detail only applies to --widening-preview": "detail",
    "--until only applies to the default rate mode": "until",
    "--until must be later than --since": "until_order",
}


class _Clock:
    """`cli.eval`'s ``datetime``: ``now`` answers `NOW`; ``isinstance``
    against it is against the real class."""

    def now(self, tz: Any = None) -> datetime:
        assert tz is UTC
        return NOW

    def __instancecheck__(self, obj: Any) -> bool:
        return isinstance(obj, datetime)


def _us(span: timedelta) -> int:
    return (span.days * 86400 + span.seconds) * 1_000_000 + span.microseconds


def _bound(value: Any) -> Any:
    if value is None:
        return None
    if isinstance(value, timedelta):
        return {"span": _us(value)}
    assert isinstance(value, datetime)
    return {"at": value.isoformat()}


def _int(value: Any) -> Any:
    return None if value is None else str(value)


def _text(name: str, value: str | None) -> dict[str, Any]:
    return {name: None} if value is None else text_field(name, value)


def _recorders(seen: dict[str, Any]) -> list[Any]:
    def since_of(since: timedelta | None) -> Any:
        return None if since is None else _us(since)

    def report(ctx: Any, since: Any, output: Any, parser: Any) -> None:
        seen["mode"] = "report"
        seen["call"] = {"since": since_of(since), **_text("output", output)}

    def tool_usage(ctx: Any, since: Any, json_out: bool) -> None:
        seen["mode"] = "tool_usage"
        seen["call"] = {"since": since_of(since), "json": json_out}

    def sweep(ctx: Any, since: Any, json_out: bool) -> None:
        seen["mode"] = "threshold_sweep"
        seen["call"] = {"since": since_of(since), "json": json_out}

    def widening(ctx: Any, since: Any, detail: bool, json_out: bool) -> None:
        seen["mode"] = "widening_preview"
        seen["call"] = {"since": since_of(since), "detail": detail, "json": json_out}

    def rate(ctx: Any, now: datetime, **kw: Any) -> None:
        assert now is NOW
        seen["mode"] = "rate"
        seen["call"] = {
            "window_since": _bound(kw["window_since"]),
            "window_until": _bound(kw["window_until"]),
            **_text("scope", kw["scope"]),
            "min_retrievals": _int(kw["endorsement_min_retrievals"]),
            "silent_miss_limit": _int(kw["silent_miss_limit"]),
            "json": kw["json_out"],
        }

    def cli_context() -> Any:
        seen["opened"] = True
        return object()

    return [
        patch.object(eval_cmd, "_run_report_mode", report),
        patch.object(eval_cmd, "_run_tool_usage_mode", tool_usage),
        patch.object(eval_cmd, "_run_sweep_mode", sweep),
        patch.object(eval_cmd, "_run_widening_mode", widening),
        patch.object(eval_cmd, "_run_rate_mode", rate),
        patch.object(eval_cmd, "cli_context", cli_context),
        patch.object(eval_cmd, "datetime", _Clock()),
    ]


def _run(argv: list[str], width: int = 78) -> dict[str, Any]:
    """`cli.main` over ``eval`` and `argv`: the plan, or the exit."""
    seen: dict[str, Any] = {}
    out, err = io.StringIO(), io.StringIO()
    columns = str(width + 2)
    with contextlib.ExitStack() as stack:
        for p in _recorders(seen):
            stack.enter_context(p)
        stack.enter_context(
            patch.dict(
                os.environ,
                {
                    "COLUMNS": columns,
                    "LINES": "24",
                    "NO_COLOR": "1",
                    "PYTHON_COLORS": "0",
                },
            )
        )
        stack.enter_context(patch.object(sys, "argv", ["bettermemory", "eval", *argv]))
        stack.enter_context(contextlib.redirect_stdout(out))
        stack.enter_context(contextlib.redirect_stderr(err))
        try:
            cli.main()
        except SystemExit as exc:
            assert not seen, "an exit before the open"
            return {"code": exc.code, "out": out.getvalue(), "err": err.getvalue()}
    assert seen.pop("opened") is True
    assert out.getvalue() == "" and err.getvalue() == ""
    return seen


def _kind(err: str) -> str:
    """The refusal a stderr ends in, by its message alone."""
    marker = "bettermemory eval: error: "
    if marker not in err:
        # The root parser's own exit (leftovers after the subcommand).
        message = err.rsplit("error: ", 1)[1].rstrip("\n")
    else:
        message = err.rsplit(marker, 1)[1].rstrip("\n")
    if message in _MESSAGES:
        return _MESSAGES[message]
    if message.startswith(("--since: ", "--until: ")):
        return "window"
    if message.startswith("argument "):
        return "argument"
    assert message.startswith("unrecognized arguments: "), message
    return "unrecognized"


def _row(argv: list[str]) -> dict[str, Any]:
    answer = _run(argv)
    if "mode" in answer:
        return {"argv": argv, **answer}
    assert answer["code"] == 2 and answer["out"] == "", answer
    return {"argv": argv, "code": answer["code"], "refusal": _kind(answer["err"])}


# ---------------------------------------------------------------------------
# cli_eval.jsonl (not gated)
# ---------------------------------------------------------------------------

_SINCES = [
    "30d",
    "all",
    "",
    "  ",
    " 12h ",
    "90m",
    "45s",
    "1d",
    "007d",
    "2026-10-01T00:00:00Z",
    "2026-10-01T00:00:00z",
    " 2026-10-01T00:00:00Z ",
    "2026-10-01T00:00:00+02:00",
    "2026-10-01T00:00:00-05:30",
    "2026-10-01T00:00:00.5Z",
    "2026-11-15T12:00:00.123456Z",
    "2026-11-15T12:00:00.123455Z",
    "2026-11-15T13:00:00.123456+01:00",
    "0001-01-02T00:00:00Z",
    "1970-01-01T00:00:00Z",
]

_UNTILS = [
    "1d",
    "29d",
    "all",
    "",
    "2026-11-01T00:00:00Z",
    "2027-01-01T00:00:00Z",
    "9999-12-31T23:59:59Z",
]

ACCEPTED: list[list[str]] = [
    [],
    *[["--since", s] for s in _SINCES],
    *[["--since=" + s] for s in _SINCES[:3]],
    *[["--until", u] for u in _UNTILS],
    ["--since", "all", "--until", "1d"],
    ["--since", "2026-10-01T00:00:00Z", "--until", "2026-10-02T00:00:00Z"],
    ["--since", "2026-10-01T00:00:00Z", "--until", "1d"],
    [
        "--since",
        "2026-11-15T12:00:00.123455Z",
        "--until",
        "2026-11-15T12:00:00.123456Z",
    ],
    ["--scope", "repo"],
    ["--scope", ""],
    ["--scope", "\udcff"],
    ["--min-retrievals", "5"],
    ["--min-retrievals", "0"],
    ["--min-retrievals", "-3"],
    ["--min-retrievals=+12"],
    ["--min-retrievals", "99999999999999999999999"],
    ["--silent-miss-limit", "0"],
    ["--silent-miss-limit", "-1"],
    ["--json"],
    ["--scope", "a", "--scope", "b", "--json"],
    ["--min", "4", "--sil", "6", "--sc", "s"],
    ["--tool-usage"],
    ["--tool-usage", "--json", "--scope", "x", "--min-retrievals", "3"],
    ["--tool-usage", "--since", "all"],
    ["--tool-usage", "--since", "2026-10-01T00:00:00Z"],
    ["--tool-usage", "--since", "2026-11-15T12:00:00.123456Z"],
    ["--threshold-sweep"],
    ["--threshold-sweep", "--json", "--since", "7d"],
    ["--widening-preview"],
    ["--widening-preview", "--detail"],
    ["--widening-preview", "--detail", "--json", "--since", "1h"],
    ["--wid", "--det"],
    ["--report"],
    ["--report", "--output", "out.md"],
    ["--report", "--output="],
    ["--rep", "--out", "r.md", "--since", "all"],
    ["--report", "--scope", "x", "--min-retrievals", "3", "--silent-miss-limit", "4"],
    ["--report", "--since", "2026-10-01T00:00:00+02:00"],
]

REFUSED: list[list[str]] = [
    ["--report", "--tool-usage"],
    ["--report", "--threshold-sweep"],
    ["--report", "--widening-preview"],
    ["--report", "--detail"],
    ["--report", "--json"],
    ["--report", "--tool-usage", "--json"],
    ["--report", "--json", "--until", "1d"],
    ["--output", "x"],
    ["--output", "x", "--json"],
    ["--output", "x", "--tool-usage", "--threshold-sweep"],
    ["--output", "x", "--detail"],
    ["--tool-usage", "--threshold-sweep"],
    ["--threshold-sweep", "--widening-preview"],
    ["--tool-usage", "--widening-preview", "--detail"],
    ["--tool-usage", "--threshold-sweep", "--widening-preview"],
    ["--tool-usage", "--threshold-sweep", "--until", "1d"],
    ["--detail"],
    ["--detail", "--tool-usage"],
    ["--detail", "--until", "1d"],
    ["--detail", "--since", "nonsense"],
    ["--tool-usage", "--until", "1d"],
    ["--threshold-sweep", "--until", ""],
    ["--widening-preview", "--until", "all"],
    ["--report", "--until", "1d"],
    ["--tool-usage", "--since", "nonsense", "--threshold-sweep"],
    ["--tool-usage", "--since", "nonsense"],
    ["--since", "nonsense"],
    ["--since", "ALL"],
    ["--since", "0d"],
    ["--since=-5d"],
    ["--since", "5w"],
    ["--since", "2027-01-01T00:00:00Z"],
    ["--since", "2026-11-15T12:00:00.123457Z"],
    ["--since", "2026-10-01T00:00:00"],
    ["--since", "2026-10-01"],
    ["--since", "2026-13-01T00:00:00Z"],
    ["--since", "999999999d"],
    ["--since", "740000d"],
    ["--since", "100000000000000000000000d"],
    ["--since", "0001-01-01T00:00:00+00:01"],
    ["--until", "nonsense"],
    ["--until", "0d"],
    ["--until", "2026-10-01T00:00:00"],
    ["--until", "999999999d"],
    ["--since", "nonsense", "--until", "nonsense"],
    ["--since", "1d", "--until", "2d"],
    ["--since", "1d", "--until", "1d"],
    ["--since", "1d", "--until", "24h"],
    ["--since", "2026-10-02T00:00:00Z", "--until", "2026-10-01T00:00:00Z"],
    ["--since", "2026-10-01T00:00:00Z", "--until", "2026-10-01T02:00:00+02:00"],
    ["--min-retrievals", "x"],
    ["--min-retrievals", "1.5"],
    ["--min-retrievals", ""],
    ["--min-retrievals", "0x10"],
    ["--silent-miss-limit", "ten"],
    ["--min-retrievals", "x", "--report", "--tool-usage"],
    ["--report", "--tool-usage", "--min-retrievals", "x"],
    ["--min-retrievals"],
    ["--since"],
    ["--json=1"],
    ["--bogus"],
    ["stray"],
    ["--report", "--tool-usage", "stray"],
]


def generate() -> dict[str, bytes]:
    rows = [_row(argv) for argv in ACCEPTED]
    assert all("mode" in r for r in rows), [r for r in rows if "mode" not in r]
    refused = [_row(argv) for argv in REFUSED]
    assert all("refusal" in r for r in refused), [r for r in refused if "mode" in r]
    rows += refused
    header = {
        "fixture": "cli_eval",
        "now": NOW.isoformat(),
        "w": 78,
        "cases": len(rows),
    }
    out = []
    for row in rows:
        argv = row.pop("argv")
        if any(0xD800 <= ord(ch) <= 0xDFFF for a in argv for ch in a):
            row["argv_cps"] = [[ord(ch) for ch in a] for a in argv]
        else:
            row["argv"] = argv
        out.append(row)
    return {"cli_eval.jsonl": jsonl([header, *out])}


# ---------------------------------------------------------------------------
# cli_eval_python.jsonl (gated on the Python release)
# ---------------------------------------------------------------------------

#: `type=int` over texts `int()` reads or refuses.
_INTS = [
    "x",
    "1.5",
    "1_0",
    " 7 ",
    "\t7\n",
    "\uff17",
    "\u0663\u0660",
    "1__0",
    "_1",
    "1_",
    "+",
    "-0",
    "\u00a07",
    "1" * 4300,
    "1" * 4301,
    "0" * 4301,
]

#: Bounds at `fromisoformat`'s edges.
_EDGES = [
    ["--since", "2026-10-01T00:00Z"],
    ["--since", "2026-10-01T00Z"],
    ["--since", "2026-10-01 00:00:00Z"],
    ["--since", "2026-10-01T00:00:00.123Z"],
    ["--since", "2026-10-01T00:00:00,5Z"],
    ["--since", "2026-W40-1T00:00:00Z"],
    ["--since", "2026-10-01T000000Z"],
    ["--since", "2026-10-01T00:00:00+0200"],
    ["--since", "2026-10-01T00:00:00+02"],
    ["--since", "2026-10-01T24:00:00Z"],
    ["--since", "2026-10-01T00:00:00+00:00:30"],
    ["--since", "2026-10-01T00:00:00ZZ"],
    ["--since", "2026-10-01T00:00:00.000000001Z"],
    ["--since", "1" * 4301 + "d"],
    ["--until", "1" * 4301 + "d"],
    ["--until", "2026-11-01T00:00Z"],
    ["--until", "2026-11-15T24:00:00Z"],
    ["--since", "\u0661d"],
]

#: Argvs whose refusal kind itself follows the release: 3.13 reads a
#: value that starts with ``-`` after ``--since`` as an option ("expected
#: one argument"), 3.14 reads it as the value.
RELEASE_KINDS: list[list[str]] = [
    ["--since", "-5d"],
]

PYTHON_ARGVS: list[list[str]] = [
    ["--help"],
    ["-h", "--report", "--tool-usage"],
    ["--report", "--tool-usage", "-h"],
    *REFUSED,
    *RELEASE_KINDS,
    *[["--min-retrievals", text] for text in _INTS],
    *[["--silent-miss-limit=" + text] for text in _INTS[:6]],
    *_EDGES,
]


#: The shortest run of one character `_squeeze` spells as a run.
RUN = 64


def _squeeze(value: Any) -> Any:
    """Every run of `RUN` or more of one character in a text, spelled
    ``<run:C*N>``; lists and dicts walked."""
    if isinstance(value, list):
        return [_squeeze(v) for v in value]
    if isinstance(value, dict):
        return {k: _squeeze(v) for k, v in value.items()}
    if not isinstance(value, str):
        return value
    out, i = [], 0
    while i < len(value):
        j = i
        while j < len(value) and value[j] == value[i]:
            j += 1
        out.append(f"<run:{value[i]}*{j - i}>" if j - i >= RUN else value[i:j])
        i = j
    return "".join(out)


def generate_python() -> dict[str, bytes]:
    v = sys.version_info
    running = f"{v.major}.{v.minor}.{v.micro}"
    header: dict[str, Any] = {
        "fixture": "cli_eval_python",
        "python": REPRODUCES,
        "now": NOW.isoformat(),
        "run": RUN,
    }
    if running != REPRODUCES:
        # Declined: the rows are 3.13.13's alone.
        header["declined"] = running
        return {"cli_eval_python.jsonl": jsonl([header])}
    # The eval parser's usage at width 78: a refusal's stderr is it and one
    # line, kept as ``message`` alone.
    usage = _run(["--report", "--json"])["err"].split("bettermemory eval: error:")[0]
    header["usage"] = usage
    rows = []
    for width in WIDTHS:
        for argv in PYTHON_ARGVS if width == 78 else PYTHON_ARGVS[:1]:
            answer = _run(argv, width)
            row: dict[str, Any] = {"w": width}
            if any(0xD800 <= ord(ch) <= 0xDFFF for a in argv for ch in a):
                row["argv_cps"] = [[ord(ch) for ch in a] for a in argv]
            else:
                row["argv"] = argv
            if "mode" in answer:
                row.update(answer)
            else:
                row["code"] = answer["code"]
                row.update(text_field("out", answer["out"]))
                err = answer["err"]
                if width == 78 and err.startswith(usage):
                    row.update(text_field("message", err[len(usage) :]))
                else:
                    row.update(text_field("err", err))
            rows.append(_squeeze(row))
    header["cases"] = len(rows)
    return {"cli_eval_python.jsonl": jsonl([header, *rows])}


__all__ = ["generate", "generate_python"]
