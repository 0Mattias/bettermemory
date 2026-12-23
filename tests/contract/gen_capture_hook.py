"""Fixtures: the Stop endpoint's capture half (``capture_hook.jsonl``,
ungated, and ``capture_hook_posix.jsonl``, POSIX only).

The native build reads them in
``native/crates/bettermemory-core/src/capture_hook.rs`` and
``owner_probe.rs``. This pins `capture_hook`'s `read_stretch`,
`unflushed_reply`, `_session_transcript`, `_close_expired`,
`_project_scopes`, `on_stop` and `close_failed`, and `owner_prompt`'s
`probe_text`.

``capture_hook.jsonl`` holds the pure rows:

- ``stretch``: `read_stretch` over a file of the bytes ``x`` (hex) read
  from offset 0, its ``o`` ``[chars, since, prompt_times, compacted,
  tail]`` or ``e`` the class raised;
- ``unflushed``: `unflushed_reply` of a stretch whose tail is ``tail``
  and the reply ``reply``;
- ``probe``: `probe_text(text, cut=cut)`.

``capture_hook_posix.jsonl`` holds the rows that read paths: ``stem``
(`Path(p).stem`), ``scopes`` (`_project_scopes` with
`scope_match.project_scopes_and_roots` answering ``roots``), ``file``
(`_session_transcript` over the scratch files ``files`` under the root,
``HOME`` the root's ``home`` and the working directory the root), and
``stop`` and ``failed``: `on_stop` and `close_failed` over `_Store`, a
stand-in for `Store` holding the log rows ``log`` (`capture_rows`,
`record_capture` with its guard, and `batch()`, which takes back the rows
its body wrote when it raises), with `models.utcnow` answering `CLOCK`,
`generate_ulid` ``01KCAPTURE`` and a 16-digit count, and
`secrets.token_bytes` eight bytes of 0x11, then 0x22, as
`gen_capture_batch_store` patches them. The transcript ``t`` is written
to ``<root>/t/<name>`` (``tn``, default ``s1.jsonl``); `hook._origin_for`
answers ``wt`` (``{"root": text}``, or ``{"raise": class}``) and records
the `str` of the path it is given; `project_scopes_and_roots` answers
``roots`` (or raises ``roots_raise``). Each row's ``o`` is the step
(``[action, batch, instruction index]``) or null, ``e`` the class raised, ``w``
the rows written (``[seq, ts, session, kind, payload]``), ``calls`` the
`_origin_for` paths, the roots reads and the batches entered, ``draws``
the clock, ULID and token draws. The header holds the transcripts
(``transcripts``, each as ``_hex`` spells it) and the instructions
(``instructions``) the rows name by their index. Paths are written with the scratch root
as ``<root>``.
"""

from __future__ import annotations

import contextlib
import json
import os
import tempfile
from collections.abc import Iterator
from datetime import datetime
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import capture, capture_hook
from bettermemory.config import CaptureConfig, Config
from bettermemory.log import CAPTURE_KINDS, LogRow, canonical_payload
from bettermemory.owner_prompt import probe_text

from ._common import jsonl

CLOCK = "2026-11-15T10:10:00+00:00"
ROW_TS = "2026-11-15T10:05:00.000Z"
T = "2026-11-15T10:00:00.000Z"


class _Store:
    def __init__(self, log: list[list[Any]]) -> None:
        self.rows = [LogRow(seq, ts, ses, k, p, "", "") for seq, ts, ses, k, p in log]
        self.written: list[LogRow] = []
        self.batches = 0

    def capture_rows(self, kinds: Any, *, since_seq: int = 0) -> Iterator[LogRow]:
        names = set(kinds) & CAPTURE_KINDS
        return iter([r for r in self.rows if r.kind in names and r.seq > since_seq])

    def record_capture(
        self,
        kind: str,
        payload: Any,
        *,
        session: str | None = None,
        ts: str | None = None,
        guard: Any = None,
    ) -> LogRow:
        if kind not in CAPTURE_KINDS:
            raise ValueError(f"{kind!r} is not a capture kind")
        if guard is not None:
            guard()
        seq = (self.rows[-1].seq if self.rows else 0) + 1
        row = LogRow(
            seq,
            ROW_TS if ts is None else ts,
            session,
            kind,
            canonical_payload(dict(payload)),
            "",
            "",
        )
        self.rows.append(row)
        self.written.append(row)
        return row

    @contextlib.contextmanager
    def batch(self) -> Iterator[None]:
        self.batches += 1
        rows, written = len(self.rows), len(self.written)
        try:
            yield
        except BaseException:
            del self.rows[rows:]
            del self.written[written:]
            raise


def _p(**fields: Any) -> str:
    return json.dumps(fields, separators=(",", ":"))


def _open(batch: str, token: str, session: str, **more: Any) -> str:
    return _p(batch=batch, token=token, session_id=session, **more)


def _hex(data: bytes) -> list[list[Any]]:
    """`data` as ``[[hex, count], ...]``: a run of one byte 16 long or
    longer as the byte and its count, the bytes between as one piece."""
    out: list[list[Any]] = []
    i, plain = 0, bytearray()
    while i < len(data):
        j = i
        while j < len(data) and data[j] == data[i]:
            j += 1
        if j - i >= 16:
            if plain:
                out.append([plain.hex(), 1])
                plain = bytearray()
            out.append([data[i : i + 1].hex(), j - i])
        else:
            plain += data[i:j]
        i = j
    if plain:
        out.append([plain.hex(), 1])
    return out


def _line(row: dict[str, Any]) -> bytes:
    return json.dumps(row).encode() + b"\n"


def _user(text: Any, ts: str | None = "2026-11-15T09:00:00Z", **more: Any) -> bytes:
    row: dict[str, Any] = {"type": "user", "message": {"role": "user", "content": text}}
    if ts is not None:
        row["timestamp"] = ts
    row.update(more)
    return _line(row)


def _assistant(text: str, ts: str = "2026-11-15T09:01:00Z") -> bytes:
    return _line(
        {
            "type": "assistant",
            "timestamp": ts,
            "message": {"content": [{"type": "text", "text": text}]},
        }
    )


WORDS = "the deploy script reads its settings from the shared folder " * 8


def _stretch_rows() -> list[dict[str, Any]]:
    blobs: list[bytes] = [
        b"",
        b"\n\n  \r\n",
        _user("hello there") + _assistant("hi back"),
        _user("one", ts=None) + _user("two", ts="2026-11-15T09:02:00Z"),
        _assistant("a") + _assistant("b") + _user("c") + _assistant("d"),
        _line({"type": "system", "subtype": "compact_boundary", "timestamp": "x"})
        + _user("after"),
        _line({"type": "compact_boundary"}) + _assistant("z"),
        _line({"type": "user", "message": {"content": [{"type": "tool_result"}]}}),
        _line({"timestamp": 5, "type": "user", "message": {"content": "n"}})
        + _user("m", ts="T1"),
        b"[1,2]\n{bad\n" + _user("ok") + b'"str"\r' + _assistant("q"),
        _user("<system-reminder>x</system-reminder> typed words"),
        _user("<system-reminder>only</system-reminder>"),
        _user("hi", isMeta=True) + _user("hey", isCompactSummary=True),
        _user([{"type": "text", "text": "block one"}, {"type": "text", "text": "two"}]),
        _line({"type": "assistant", "message": "not a dict"}),
        _line({"type": "assistant", "message": {"content": "plain"}}),
        _user("caf\u00e9 \u00a0 words") + _assistant("\u4e2d\u6587"),
        b"\xff\xfe" + '{"type": "user"}'.encode("utf-16-le") + b"\n",
        b"\xef\xbb\xbf" + _user("bom row"),
        _user("x" * 3000),
        b"[" * 100_000 + b"\n",
        _line({"type": "user", "message": {"content": "dup"}, "type ": 1})
        + b'{"type": "user", "type": "assistant", "message": {"content": [{"type": "text", "text": "last wins"}]}}\n',
        _user("a\rb") + b"\r\n" + _user("crlf"),
        _user("<pasted_content id=1>p</pasted_content>", turnOrigin="human")
        + _user("not mine", turnOrigin="bot"),
    ]
    out = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "t.jsonl"
        for data in blobs:
            path.write_bytes(data)
            try:
                s = capture_hook.read_stretch(path, 0)
                row: dict[str, Any] = {
                    "o": [s.chars, s.since, s.prompt_times, s.compacted, s.tail],
                    "e": None,
                }
            except Exception as e:  # noqa: BLE001
                row = {"o": None, "e": type(e).__name__}
            out.append({"k": "stretch", "x": _hex(data), **row})
    return out


def _unflushed_rows() -> list[dict[str, Any]]:
    cases = [
        ("", ""),
        ("abc", ""),
        ("", "  \n "),
        ("", "reply"),
        ("one two three", "two three"),
        ("one\ntwo   three", "two\tthree"),
        ("one two", "two three"),
        ("x", "x "),
        ("aaaaab", "aab"),
        ("abababac", "ababac"),
        ("a\u00a0b", "a b"),
        ("a\u200bb", "a b"),
        ("\u3000lead", "lead"),
        ("tail", "  tail  "),
    ]
    out = []
    for tail, reply in cases:
        n = capture_hook.unflushed_reply(capture_hook.Stretch(tail=tail), reply)
        out.append({"k": "unflushed", "tail": tail, "reply": reply, "o": n})
    return out


def _probe_rows() -> list[dict[str, Any]]:
    texts = [
        "plain",
        "<system-reminder>a</system-reminder>b",
        "<SYSTEM-REMINDER attr='1'>a\nb</system-reminder  >c",
        "<system-reminder/>x",
        "<system-reminder>open only",
        "<system-reminderx>no</system-reminderx>",
        "<pasted_content>p</pasted_content><artifact-view-context id=2>v</artifact-view-context>end",
        "<system-reminder>1</system-reminder><system-reminder>2</system-reminder>",
        "x" * 2010,
        "<system-reminder>" + "y" * 1995 + "</system-reminder>" + "z" * 10,
    ]
    out = []
    for text in texts:
        for cut in (True, False):
            out.append(
                {"k": "probe", "text": text, "cut": cut, "o": probe_text(text, cut=cut)}
            )
    return out


def _stem_rows() -> list[dict[str, Any]]:
    names = [
        "/a/s1.jsonl",
        "s1",
        "a.",
        ".a",
        "a.b.c",
        "/",
        "",
        "/x/..",
        "a..",
        "/d/ s1.jsonl",
    ]
    return [{"k": "stem", "p": n, "o": Path(n).stem} for n in names]


def _scopes_rows() -> list[dict[str, Any]]:
    roots = {
        "projects:a": "/w/a",
        "projects:ab": "/w/a/b/",
        "projects:c": "/w/c",
        "projects:same": "/w/a/b",
        "projects:dot": "/w/./d/../e",
    }
    cwds = [
        "/w/a",
        "/w/a/b/c",
        "/w/ab",
        "/w/c/",
        "/w//c/x",
        "/w/e/x",
        "/x",
        "",
        "/w/a/b",
    ]
    out = []
    for cwd in cwds:
        with mock.patch(
            "bettermemory.scope_match.project_scopes_and_roots",
            lambda store: (set(roots), roots),
        ):
            got = capture_hook._project_scopes(object(), cwd)  # type: ignore[arg-type]
        out.append({"k": "scopes", "roots": list(roots.items()), "cwd": cwd, "o": got})
    return out


def _root_text(text: Any, root: str) -> Any:
    if isinstance(text, str):
        return text.replace(root, "<root>")
    return text


def _file_rows() -> list[dict[str, Any]]:
    cases: list[tuple[Any, Any]] = [
        ("s1", "<root>/t/s1.jsonl"),
        ("s1", "t/s1.jsonl"),
        ("s1", "~/s1.jsonl"),
        ("s1", "<root>/t/link.jsonl"),
        ("s1", "<root>/t/dir/s1.jsonl"),
        ("s1", "<root>/t/s1.jsonl.d"),
        ("s1", "<root>/t/missing.jsonl"),
        ("s2", "<root>/t/s1.jsonl"),
        ("s1", "<root>/t/s1"),
        ("s1", "<root>/t/../t/./s1.jsonl"),
        ("", "<root>/t/s1.jsonl"),
        (None, "<root>/t/s1.jsonl"),
        (1, "<root>/t/s1.jsonl"),
        ("s1", ""),
        ("s1", None),
        ("s1", 5),
        ("s1.x", "<root>/t/s1.x.jsonl"),
    ]
    out = []
    with tempfile.TemporaryDirectory() as tmp:
        root = os.path.realpath(tmp)
        os.makedirs(f"{root}/t/dir/s1.jsonl")
        os.makedirs(f"{root}/t/s1.jsonl.d")
        os.makedirs(f"{root}/home")
        for name in (
            "t/s1.jsonl",
            "t/s1",
            "home/s1.jsonl",
            "t/s1.x.jsonl",
            "t/real.jsonl",
        ):
            Path(root, name).write_bytes(b"{}\n")
        os.symlink(f"{root}/t/s1.jsonl", f"{root}/t/link.jsonl")
        here = os.getcwd()
        os.chdir(root)
        try:
            with mock.patch.dict(os.environ, {"HOME": f"{root}/home"}):
                for session, transcript in cases:
                    given = (
                        transcript.replace("<root>", root)
                        if isinstance(transcript, str)
                        else transcript
                    )
                    got = capture_hook._session_transcript(session, given)
                    out.append(
                        {
                            "k": "file",
                            "session": session,
                            "transcript": transcript,
                            "o": None if got is None else _root_text(str(got), root),
                        }
                    )
        finally:
            os.chdir(here)
    return out


def _settled(
    batch: str, session: str, watermark: Any, ts: str = T, outcome: str = "settled"
) -> list[Any]:
    return [
        0,
        ts,
        session,
        "capture_close",
        _p(batch=batch, session_id=session, outcome=outcome, watermark=watermark),
    ]


def _numbered(rows: list[list[Any]]) -> list[list[Any]]:
    return [[i + 1, *row[1:]] for i, row in enumerate(rows)]


TOK = "0123456789abcdef"
BIG = _user(WORDS * 3) + _assistant(WORDS * 2)


def _stop_cases() -> list[dict[str, Any]]:
    base = {"session_id": "s1", "transcript_path": "<root>/t/s1.jsonl", "attended": "1"}
    on = {"stop_checkpoint": True, "checkpoint_tokens": 500, "daily_cap": 12}
    open_b1 = [
        0,
        "2026-11-15T10:05:00.000Z",
        "s1",
        "capture_open",
        _open("b1", TOK, "s1", offset=0, transcript_bytes=7),
    ]
    size = len(BIG)
    open_same = [
        0,
        "2026-11-15T10:05:00.000Z",
        "s1",
        "capture_open",
        _open("b1", TOK, "s1", offset=3, transcript_bytes=size),
    ]
    old = [
        0,
        "2026-11-15T09:00:00.000Z",
        "s9",
        "capture_open",
        _open("b0", TOK, "s9", offset=2, transcript_bytes=9),
    ]
    cases: list[dict[str, Any]] = [
        {"name": "off", "cfg": {**on, "stop_checkpoint": False}, "p": base},
        {"name": "unattended", "cfg": on, "p": {**base, "attended": "0"}},
        {"name": "attended_int", "cfg": on, "p": {**base, "attended": 1}},
        {
            "name": "attended_missing",
            "cfg": on,
            "p": {k: v for k, v in base.items() if k != "attended"},
        },
        {"name": "dry_run", "cfg": on, "p": {**base, "dry_run": 1}},
        {"name": "dry_run_falsy", "cfg": on, "p": {**base, "dry_run": ""}},
        {"name": "no_session", "cfg": on, "p": {**base, "session_id": None}},
        {"name": "session_not_str", "cfg": on, "p": {**base, "session_id": 3}},
        {"name": "wrong_stem", "cfg": on, "p": {**base, "session_id": "s2"}},
        {
            "name": "missing_file",
            "cfg": on,
            "p": {**base, "transcript_path": "<root>/t/none.jsonl"},
        },
        {"name": "opens", "cfg": on, "p": base},
        {
            "name": "opens_cwd",
            "cfg": on,
            "p": {**base, "cwd": "<root>/w/a/"},
            "wt": {"root": "<root>/w"},
            "roots": [["projects:a", "<root>/w/a"], ["projects:w", "<root>/w"]],
        },
        {
            "name": "opens_cwd_none_root",
            "cfg": on,
            "p": {**base, "cwd": "rel//x"},
            "wt": {"root": None},
            "roots": [],
        },
        {
            "name": "origin_raises",
            "cfg": on,
            "p": {**base, "cwd": "/c"},
            "wt": {"raise": "OSError"},
        },
        {
            "name": "roots_raise",
            "cfg": on,
            "p": {**base, "cwd": "/c"},
            "wt": {"root": None},
            "roots_raise": "KeyError",
        },
        {"name": "cwd_not_str", "cfg": on, "p": {**base, "cwd": 7}},
        {"name": "below_size", "cfg": on, "p": base, "t": _user("short")},
        {
            "name": "below_chars",
            "cfg": on,
            "p": base,
            "t": _line(
                {
                    "type": "user",
                    "message": {"content": [{"type": "tool_result", "x": "y" * 3000}]},
                }
            )
            + _user("tiny"),
        },
        {
            "name": "reply_counts",
            "cfg": on,
            "p": {**base, "last_assistant_message": "r" * 15},
            "t": _user("w" * 1990),
        },
        {
            "name": "reply_in_file",
            "cfg": on,
            "p": {**base, "last_assistant_message": "the  deploy\nscript"},
            "t": _user("w" * 1970) + _assistant("the deploy script"),
        },
        {
            "name": "reply_partly_in_file",
            "cfg": on,
            "p": {**base, "last_assistant_message": "the deploy scripts"},
            "t": _user("w" * 1970) + _assistant("the deploy script"),
        },
        {
            "name": "reply_not_str",
            "cfg": on,
            "p": {**base, "last_assistant_message": 5},
        },
        {"name": "tokens_raised", "cfg": {**on, "checkpoint_tokens": 10}, "p": base},
        {"name": "tokens_high", "cfg": {**on, "checkpoint_tokens": 100000}, "p": base},
        {"name": "cap_reached", "cfg": {**on, "daily_cap": 0}, "p": base},
        {
            "name": "cap_counts_today",
            "cfg": {**on, "daily_cap": 1},
            "p": base,
            "log": [
                [
                    0,
                    "2026-11-15T01:00:00.000Z",
                    "s5",
                    "capture_open",
                    _open("b5", TOK, "s5", offset=0, transcript_bytes=1),
                ],
                _settled("b5", "s5", 1),
            ],
        },
        {
            "name": "cap_skips_failed",
            "cfg": {**on, "daily_cap": 1},
            "p": base,
            "log": [
                [
                    0,
                    "2026-11-15T01:00:00.000Z",
                    "s5",
                    "capture_open",
                    _open("b5", TOK, "s5", offset=0, transcript_bytes=1),
                ],
                _settled("b5", "s5", 1, outcome="failed"),
            ],
        },
        {
            "name": "watermark_since",
            "cfg": on,
            "p": base,
            "log": [
                [0, T, "s1", "capture_open", _open("b2", TOK, "s1")],
                _settled("b2", "s1", 10),
            ],
            "t": b"x" * 10
            + _user("w" * 1600, ts="2026-11-15T09:30:00Z")
            + _assistant(WORDS),
        },
        {
            "name": "watermark_past_size",
            "cfg": on,
            "p": base,
            "log": [
                [0, T, "s1", "capture_open", _open("b2", TOK, "s1")],
                _settled("b2", "s1", 10**9),
            ],
        },
        {
            "name": "watermark_negative",
            "cfg": on,
            "p": base,
            "log": [
                [0, T, "s1", "capture_open", _open("b2", TOK, "s1")],
                _settled("b2", "s1", -5),
            ],
        },
        {
            "name": "watermark_huge",
            "cfg": on,
            "p": base,
            "log": [
                [0, T, "s1", "capture_open", _open("b2", TOK, "s1")],
                _settled("b2", "s1", 10**40),
            ],
        },
        {
            "name": "watermark_other_session",
            "cfg": on,
            "p": base,
            "log": [
                [0, T, "s2", "capture_open", _open("b2", TOK, "s2")],
                _settled("b2", "s2", 10),
            ],
        },
        {
            "name": "compacted",
            "cfg": on,
            "p": base,
            "t": _line({"type": "system", "subtype": "compact_boundary"}) + BIG,
        },
        {
            "name": "settles",
            "cfg": on,
            "p": {**base, "stop_hook_active": True},
            "log": [open_b1],
        },
        {
            "name": "settles_none_open",
            "cfg": on,
            "p": {**base, "stop_hook_active": True},
        },
        {
            "name": "active_not_true",
            "cfg": on,
            "p": {**base, "stop_hook_active": 1},
            "log": [open_b1],
        },
        {"name": "interrupted", "cfg": on, "p": base, "log": [open_b1]},
        {"name": "same_round", "cfg": on, "p": base, "log": [open_same]},
        {
            "name": "quiet_hour",
            "cfg": on,
            "p": base,
            "log": [
                [0, T, "s1", "capture_open", _open("b2", TOK, "s1")],
                _settled(
                    "b2", "s1", 0, ts="2026-11-15T09:30:00.000Z", outcome="interrupted"
                ),
            ],
        },
        {
            "name": "quiet_hour_over",
            "cfg": on,
            "p": base,
            "log": [
                [0, T, "s1", "capture_open", _open("b2", TOK, "s1")],
                _settled(
                    "b2", "s1", 0, ts="2026-11-15T09:10:00.000Z", outcome="interrupted"
                ),
            ],
        },
        {
            "name": "quiet_hour_edge",
            "cfg": on,
            "p": base,
            "log": [
                [0, T, "s1", "capture_open", _open("b2", TOK, "s1")],
                _settled(
                    "b2",
                    "s1",
                    0,
                    ts="2026-11-15T09:10:00.000001Z",
                    outcome="interrupted",
                ),
            ],
        },
        {
            "name": "last_close_settled",
            "cfg": on,
            "p": base,
            "log": [
                [0, T, "s1", "capture_open", _open("b2", TOK, "s1")],
                _settled("b2", "s1", 0, ts="2026-11-15T10:09:00.000Z"),
            ],
        },
        {"name": "expires_old", "cfg": on, "p": base, "log": [old]},
        {
            "name": "expires_old_closed",
            "cfg": on,
            "p": base,
            "log": [old, _settled("b0", "s9", 2)],
        },
        {
            "name": "expires_own",
            "cfg": on,
            "p": base,
            "log": [
                [
                    0,
                    "2026-11-15T09:30:00.000Z",
                    "s1",
                    "capture_open",
                    _open("b1", TOK, "s1", offset=4, transcript_bytes=5),
                ]
            ],
        },
        {
            "name": "now_given",
            "cfg": on,
            "p": base,
            "now": "2026-11-15T11:00:00+00:00",
            "log": [open_b1],
        },
        {
            "name": "tool_result_lines",
            "cfg": on,
            "p": base,
            "t": BIG
            + _line(
                {
                    "type": "user",
                    "message": {
                        "content": [{"type": "tool_result", "content": WORDS * 5}]
                    },
                }
            ),
        },
        {"name": "deep_line", "cfg": on, "p": base, "t": BIG + b"[" * 100_000 + b"\n"},
    ]
    return cases


_TRANSCRIPTS: list[bytes] = []
_INSTRUCTIONS: list[str] = []


def _instruction_id(text: str | None) -> int | None:
    if text is None:
        return None
    if text not in _INSTRUCTIONS:
        _INSTRUCTIONS.append(text)
    return _INSTRUCTIONS.index(text)


def _transcript_id(data: bytes) -> int:
    if data not in _TRANSCRIPTS:
        _TRANSCRIPTS.append(data)
    return _TRANSCRIPTS.index(data)


def _stop_row(case: dict[str, Any]) -> dict[str, Any]:
    cfg = Config()
    cfg.capture = CaptureConfig(**case["cfg"])
    log = _numbered(case.get("log", []))
    with tempfile.TemporaryDirectory() as tmp:
        root = os.path.realpath(tmp)
        os.makedirs(f"{root}/t")
        transcript = case.get("t", BIG)
        Path(root, "t", case.get("tn", "s1.jsonl")).write_bytes(transcript)

        def fill(v: Any) -> Any:
            if isinstance(v, str):
                return v.replace("<root>", root)
            if isinstance(v, list):
                return [fill(x) for x in v]
            if isinstance(v, dict):
                return {k: fill(x) for k, x in v.items()}
            return v

        payload = fill(case["p"])
        store = _Store(log)
        draws = [0, 0, 0]
        calls: list[Any] = []
        clock = datetime.fromisoformat(CLOCK)

        def utcnow() -> datetime:
            draws[0] += 1
            return clock

        def ulid() -> str:
            draws[1] += 1
            return "01KCAPTURE%016d" % draws[1]

        def token_bytes(n: int) -> bytes:
            draws[2] += 1
            return bytes([0x11 * draws[2]]) * n

        wt = fill(case.get("wt", {"root": None}))

        def origin_for(cwd: Path) -> Any:
            calls.append(["origin", _root_text(str(cwd), root)])
            if "raise" in wt:
                raise {"OSError": OSError, "ValueError": ValueError}[wt["raise"]]("x")
            return SimpleNamespace(worktree_root=wt["root"])

        roots = {k: v for k, v in fill(case.get("roots", []))}

        def scopes_and_roots(store: Any) -> Any:
            calls.append(["roots"])
            if "roots_raise" in case:
                raise KeyError("r")
            return set(roots), roots

        now = datetime.fromisoformat(case["now"]) if "now" in case else None
        with (
            mock.patch.object(capture, "utcnow", utcnow),
            mock.patch.object(capture_hook, "utcnow", utcnow),
            mock.patch.object(capture, "generate_ulid", ulid),
            mock.patch("secrets.token_bytes", token_bytes),
            mock.patch("bettermemory.hook._origin_for", origin_for),
            mock.patch(
                "bettermemory.scope_match.project_scopes_and_roots", scopes_and_roots
            ),
        ):
            try:
                step = capture_hook.on_stop(cfg, store, payload, now=now)  # type: ignore[arg-type]
                out = (
                    None
                    if step is None
                    else [
                        step.action,
                        step.batch,
                        _instruction_id(_root_text(step.instruction, root)),
                    ]
                )
                err = None
            except Exception as e:  # noqa: BLE001
                out, err = None, type(e).__name__
        calls.append(["batches", store.batches])
        return {
            "k": "stop",
            "name": case["name"],
            "cfg": case["cfg"],
            "p": case["p"],
            "log": log,
            "t": _transcript_id(transcript),
            "tn": case.get("tn", "s1.jsonl"),
            "wt": case.get("wt", {"root": None}),
            "roots": case.get("roots", []),
            "roots_raise": case.get("roots_raise"),
            "now": case.get("now"),
            "o": out,
            "e": err,
            "w": [
                [r.seq, r.ts, r.session, r.kind, _root_text(r.payload, root)]
                for r in store.written
            ],
            "calls": calls,
            "draws": draws,
        }


def _failed_rows() -> list[dict[str, Any]]:
    open_b1 = [
        1,
        T,
        "s1",
        "capture_open",
        _open("b1", TOK, "s1", offset=3, transcript_bytes=9),
    ]
    cases = [
        ("open", [open_b1], "b1", None),
        ("now_given", [open_b1], "b1", "2026-11-15T12:00:00+00:00"),
        (
            "closed",
            [
                open_b1,
                [
                    2,
                    T,
                    "s1",
                    "capture_close",
                    _p(batch="b1", session_id="s1", outcome="settled", watermark=9),
                ],
            ],
            "b1",
            None,
        ),
        ("missing", [open_b1], "b2", None),
        (
            "first_of_two",
            [
                open_b1,
                [
                    2,
                    T,
                    "s2",
                    "capture_open",
                    _open("b1", TOK, "s2", offset=5, transcript_bytes=6),
                ],
            ],
            "b1",
            None,
        ),
        ("empty", [], "b1", None),
    ]
    out = []
    for name, log, batch_id, now in cases:
        store = _Store(log)
        draws = [0, 0, 0]
        clock = datetime.fromisoformat(CLOCK)

        def utcnow() -> datetime:
            draws[0] += 1
            return clock

        with mock.patch.object(capture, "utcnow", utcnow):
            try:
                capture_hook.close_failed(
                    store,  # type: ignore[arg-type]
                    batch_id,
                    now=datetime.fromisoformat(now) if now else None,
                )
                err = None
            except Exception as e:  # noqa: BLE001
                err = type(e).__name__
        out.append(
            {
                "k": "failed",
                "name": name,
                "log": log,
                "batch": batch_id,
                "now": now,
                "e": err,
                "w": [
                    [r.seq, r.ts, r.session, r.kind, r.payload] for r in store.written
                ],
                "draws": draws,
            }
        )
    return out


def generate() -> dict[str, bytes]:
    rows = _stretch_rows() + _unflushed_rows() + _probe_rows()
    return {"capture_hook.jsonl": jsonl([{"k": "header", "cases": len(rows)}, *rows])}


def generate_posix() -> dict[str, bytes]:
    _TRANSCRIPTS.clear()
    _INSTRUCTIONS.clear()
    rows = _stem_rows() + _scopes_rows() + _file_rows()
    rows += [_stop_row(case) for case in _stop_cases()]
    rows += _failed_rows()
    header = {
        "k": "header",
        "cases": len(rows),
        "clock": CLOCK,
        "row_ts": ROW_TS,
        "transcripts": [_hex(t) for t in _TRANSCRIPTS],
        "instructions": _INSTRUCTIONS,
    }
    return {"capture_hook_posix.jsonl": jsonl([header, *rows])}
