"""Fixtures: the transcript reads behind the compact signal
(``recall_brief_reads_posix.jsonl``, ``recall_brief_reads_posix_python.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/recall_brief/transcript_reads.rs``.
This pins it to `recall_brief`'s `_marker_near`, `_session_went_on`,
`_subagents_folder`, `_subagent_transcript` and `_subagent_marker_near`,
and through them `_first_stamp`, `_agent_type`, `_AGENT_ID` and the
constants they read.

Each row builds a tree in a fresh scratch folder ``R`` (the working
directory while it runs), calls the real function and records its answer.
``@`` stands for ``R`` in every path written and read. A row:

- ``f``: ``folder`` (`_subagents_folder`, as `str`), ``marker``
  (`_marker_near`), ``went`` (`_session_went_on`), ``transcript``
  (`_subagent_transcript`) or ``subagent`` (`_subagent_marker_near`);
- ``p`` (or ``p_cps``): the transcript path, or null;
- ``at``: the stamp, `datetime.isoformat`; ``o``: ``opened_on``; ``id``
  (or ``id_cps``): the agent id;
- ``home``: what ``~`` expands to (``HOME``, else the user table's entry
  for the process's user, which the generator scripts; null for neither);
  ``users``: the user table's homes by name (``~name``);
- ``t``: the tree, each entry ``["d", rel]`` (a folder), ``["f", rel,
  content, mtime_ns]`` (a file), ``["l", rel, target]`` (a symbolic link)
  or ``["n", prefix, count, suffix, content, mtime_ns]`` (files named
  ``prefix`` + the index in three digits + ``suffix``), and ``["m", rel]``
  (the folder ``rel`` set to mode 000 once the rest is built); a content is a
  list of pieces, each a text (UTF-8), ``[text, count]`` (repeated) or
  ``{"h": hex}``;
- ``r``: the answer (a marker ``[key, at]``, a subagent ``[agent_id,
  agent_type, found_by, key, at]``, a path, a bool or null) or ``x``: the
  class raised. A raise is an outcome row: its message, which for an
  OSError, a RecursionError or a TypeError is the interpreter's, is not
  pinned.

The file is POSIX only: paths are spelled by the host's `Path`. Its rows
answer alike under Python 3.11 to 3.14 on macOS and Linux: no row reads
a folder it may not search or a name too long (`Path.is_file` raises
there under 3.11 to 3.13 and answers False under 3.14), and no other
row's stem or glob answer differs between those releases. The
``_python`` sibling holds the rows whose answer is where the JSON
decoder stops recursing (a line nested 20,000 deep), which follows the
release and the system, the stem of a name ending in a dot (``x.``
keeps its name under 3.11 to 3.13; 3.14 drops the dot), and the glob of
a folder path holding a NUL or a surrogate `os.fsencode` refuses, whose
raise from the scan follows the release (3.13 raises ValueError for a
NUL and UnicodeEncodeError for the surrogate; 3.12 answers the direct
path for a NUL). It also holds the reads that meet an OSError outside
`pathlib`'s ignored errnos: a workflow's link into a mode-000 folder
(`is_file`), a subagents folder under a mode-000 folder (`is_dir`) and a
name past ``NAME_MAX`` (ENAMETOOLONG, from `is_file` and `is_dir`).
3.11 to 3.13 raise there (PermissionError, OSError) and 3.14 answers
False, so each release records its own answer and the native build gives
3.13.13's. The generator refuses to run as root (`refuse_root`), whose
answers about a mode-000 folder are not a user's.
"""

from __future__ import annotations

import json
import os
import tempfile
from collections.abc import Iterator
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import recall_brief as rb

from ._common import jsonl, text_field
from .gen_fs_realpath import refuse_root

AT = datetime(2026, 10, 19, 12, 0, 0, tzinfo=timezone.utc)
AT_S = AT.isoformat()
_EPOCH_NS = int(AT.timestamp()) * 1_000_000_000
SUB = "@/s/subagents"


def ns(seconds: float) -> int:
    """An mtime `seconds` after `AT`, in nanoseconds."""
    return _EPOCH_NS + round(seconds * 1_000_000_000)


def z(seconds: float) -> str:
    """The stamp `seconds` after `AT`, as Claude Code writes it."""
    return (AT + timedelta(seconds=seconds)).isoformat().replace("+00:00", "Z")


def line(**row: Any) -> str:
    return json.dumps(row) + "\n"


def conv(seconds: float, kind: str = "user", **kw: Any) -> str:
    return line(type=kind, timestamp=z(seconds), **kw)


def boundary(seconds: float, uuid: Any = "m1", **kw: Any) -> str:
    row: dict[str, Any] = {"type": "system", "subtype": "compact_boundary"}
    row["timestamp"] = z(seconds)
    if uuid is not None:
        row["uuid"] = uuid
    row.update(kw)
    return line(**row)


def f(rel: str, *pieces: Any, mtime: float = 0.0) -> list[Any]:
    return ["f", rel, list(pieces), ns(mtime)]


def agent(
    name: str, *pieces: Any, mtime: float = 0.0, where: str = "s/subagents"
) -> list[Any]:
    return f(f"{where}/{name}", *pieces, mtime=mtime)


def meta(name: str, *pieces: Any) -> list[Any]:
    return f(f"s/subagents/{name}.meta.json", *pieces)


TRANSCRIPT = "@/s.jsonl"
NESTED = ["[", 20_000]
#: The longest name of one path component, in bytes, on macOS and Linux.
NAME_MAX = 255


def _folder_cases() -> Iterator[dict[str, Any]]:
    for p in (
        "a/b.jsonl",
        "/a/b.jsonl",
        "//a/b.jsonl",
        "///a/b.jsonl",
        "a//b/./c.jsonl",
        "a/b.jsonl/",
        "a/.hidden",
        "a/.hidden.jsonl",
        "a/x.tar.gz",
        "a/..",
        "a/x..jsonl",
        "/",
        "//",
        ".",
        "x",
        "x.jsonl",
        "..",
        "é/è.jsonl",
    ):
        yield {"f": "folder", "p": p}
    yield {"f": "folder", "p": None}
    yield {"f": "folder", "p": ""}
    # The stem of a name ending in a dot keeps the dot under 3.11 to 3.13;
    # 3.14 drops it (`x.` has the stem `x`): the row follows the release.
    yield {"f": "folder", "p": "a/x.", "g": "python"}
    # `~`: HOME, the user table's entry, a named user, none.
    for p, home in (
        ("~/s.jsonl", "@/hm"),
        ("~/s.jsonl", "@/hm/"),
        ("~", "@/hm"),
        ("~/s.jsonl", "/"),
        ("~/s.jsonl", "//"),
        ("~/s.jsonl", "."),
        ("~/s.jsonl", ""),
        ("~/s.jsonl", "~x"),
        ("~/s.jsonl", None),
        ("~//./s.jsonl", "@/hm"),
        ("a/~/s.jsonl", None),
        ("/~/s.jsonl", None),
    ):
        yield {"f": "folder", "p": p, "home": home}
    yield {"f": "folder", "p": "~u/x.jsonl", "users": {"u": "@/u"}}
    yield {"f": "folder", "p": "~u", "users": {"u": "@/u/"}}
    yield {"f": "folder", "p": "~v/x.jsonl", "users": {"u": "@/u"}}


def _marker_cases() -> Iterator[dict[str, Any]]:
    yield {"f": "marker", "p": None}
    yield {"f": "marker", "p": ""}
    yield {"f": "marker", "p": "@/missing.jsonl"}
    yield {"f": "marker", "p": "@/d", "t": [["d", "d"]]}
    yield {"f": "marker", "p": "@/dangling", "t": [["l", "dangling", "@/nowhere"]]}
    yield {"f": "marker", "p": "@/loop", "t": [["l", "loop", "@/loop"]]}
    yield {"f": "marker", "p": "@/s.jsonl/x", "t": [f("s.jsonl", boundary(0))]}
    yield {"f": "marker", "p": "@/a\u0000b", "t": [f("s.jsonl", boundary(0))]}
    # The window: inside, at and past each side.
    for dt in (-61, -60, -59.999999, 0, 59.999999, 60, 61):
        yield {
            "f": "marker",
            "p": TRANSCRIPT,
            "t": [f("s.jsonl", conv(-1), boundary(dt))],
        }
    # The key: uuid, else the stamp's text.
    for uuid in (None, "", 5, "u-1"):
        yield {"f": "marker", "p": TRANSCRIPT, "t": [f("s.jsonl", boundary(1, uuid))]}
    yield {
        "f": "marker",
        "p": TRANSCRIPT,
        "t": [
            f(
                "s.jsonl",
                line(
                    type="system",
                    subtype="compact_boundary",
                    timestamp="2026-10-19T12:00:01",
                ),
            )
        ],
    }
    # The newest in the window by file order, not by stamp.
    yield {
        "f": "marker",
        "p": TRANSCRIPT,
        "t": [f("s.jsonl", boundary(1, "a"), boundary(-2, "b"))],
    }
    yield {
        "f": "marker",
        "p": TRANSCRIPT,
        "t": [f("s.jsonl", boundary(1, "a"), boundary(90, "b"))],
    }
    # Not a boundary: another subtype, another type, a broken line.
    yield {
        "f": "marker",
        "p": TRANSCRIPT,
        "t": [
            f(
                "s.jsonl",
                line(type="system", subtype="compact_boundaryx", timestamp=z(0)),
                line(type="user", subtype="compact_boundary", timestamp=z(0)),
                '{"type":"system","subtype":"compact_boundary"\n',
            )
        ],
    }
    yield {
        "f": "marker",
        "p": "@/l.jsonl",
        "t": [f("s.jsonl", boundary(3)), ["l", "l.jsonl", "s.jsonl"]],
    }
    yield {"f": "marker", "p": "s.jsonl", "t": [f("s.jsonl", boundary(3))]}
    yield {
        "f": "marker",
        "p": "~/s.jsonl",
        "home": "@",
        "t": [f("s.jsonl", boundary(3))],
    }
    yield {
        "f": "marker",
        "p": "~/s.jsonl",
        "home": None,
        "t": [f("s.jsonl", boundary(3))],
    }
    # Another offset, the same instant.
    yield {
        "f": "marker",
        "p": TRANSCRIPT,
        "at": "2026-10-19T14:00:59+02:00",
        "t": [f("s.jsonl", boundary(119))],
    }
    # A naive `at` against an aware stamp: TypeError.
    yield {
        "f": "marker",
        "p": TRANSCRIPT,
        "at": "2026-10-19T12:00:00",
        "t": [f("s.jsonl", boundary(1))],
    }
    yield {
        "f": "marker",
        "p": TRANSCRIPT,
        "at": "2026-10-19T12:00:00",
        "t": [f("s.jsonl", conv(1))],
    }
    # A line nested past the decoder's depth, in a chunk with the needle.
    yield {
        "f": "marker",
        "p": TRANSCRIPT,
        "g": "python",
        "t": [f("s.jsonl", boundary(1), NESTED, "\n")],
    }


def _went_cases() -> Iterator[dict[str, Any]]:
    def went(
        *pieces: Any, o: str | None = None, at: str | None = None
    ) -> dict[str, Any]:
        row: dict[str, Any] = {
            "f": "went",
            "p": TRANSCRIPT,
            "t": [f("s.jsonl", *pieces)],
        }
        if o is not None:
            row["o"] = o
        if at is not None:
            row["at"] = at
        return row

    yield {"f": "went", "p": None}
    yield {"f": "went", "p": ""}
    yield {"f": "went", "p": "@/missing.jsonl"}
    yield {"f": "went", "p": "@/d", "t": [["d", "d"]]}
    # The newest row of the conversation, at and past the window.
    for dt in (59, 60, 60.000001, 61, -300):
        yield went(conv(dt))
    yield went(conv(61, "assistant"))
    yield went(conv(120), conv(10))
    yield went(conv(10), conv(120))
    # Rows that are not the conversation's own are passed over.
    yield went(conv(10), conv(120, isSidechain=True))
    yield went(conv(10), conv(120, isSidechain="true"))
    yield went(conv(10), conv(120, isSidechain=1))
    yield went(conv(10), conv(120, isSidechain=False))
    yield went(conv(10), conv(120, agentId="a1"))
    yield went(conv(10), conv(120, agentId=""))
    yield went(conv(10), conv(120, agentId=0))
    yield went(conv(10), conv(120, agentId=[]))
    yield went(conv(10), conv(120, agentId=[0]))
    yield went(conv(10), conv(120, "system"))
    yield went(conv(10), line(timestamp=z(120)))
    yield went(conv(10), line(type=None, timestamp=z(120)))
    yield went(conv(10), line(type=5, timestamp=z(120)))
    yield went(conv(10), line(type="User", timestamp=z(120)))
    yield went(conv(10), "[1]\n", "{\n", "   \n", '"user"\n', "\n")
    yield went(conv(120), "[1]\n", "{\n", "   \n", "\t\x0b\x0c\r\n")
    # A row without a stamp that parses is passed over.
    yield went(conv(10), line(type="user", timestamp="nope"))
    yield went(
        conv(120), line(type="user", timestamp="nope"), line(type="user", timestamp=7)
    )
    yield went(conv(120), line(type="user"))
    # Bytes that are not UTF-8 decode as U+FFFD.
    yield went({"h": "7b2274797065223a2275736572222c22780022ff22"}, "\n", conv(1))
    yield went(
        {"h": "7b2274797065223a2275736572222c2274696d657374616d70223a22"},
        z(120),
        {"h": "222c2278223a22ff227d0a"},
    )
    # An unhashable `type`: TypeError, before any other test.
    yield went(conv(120), line(type=["user"], timestamp=z(120)))
    yield went(conv(120), line(type={"a": 1}, timestamp=z(120), isSidechain=True))
    yield went(line(type=["user"]), conv(120))
    # The newest marker: none, `opened_on`, older than the hook timeout,
    # at it, newer.
    yield went(boundary(-10, "k"), conv(120), o="k")
    yield went(boundary(-10, "k"), conv(120), o="j")
    yield went(boundary(-10, "k"), conv(120))
    yield went(boundary(-601, "k"), conv(120), o="j")
    yield went(boundary(-600, "k"), conv(120), o="j")
    yield went(boundary(-599.999999, "k"), conv(120), o="j")
    yield went(boundary(-700, "k"), boundary(-10, "n"), conv(120), o="k")
    yield went(boundary(-10, "n"), boundary(-700, "k"), conv(120), o="k")
    yield went(boundary(5000, "k"), conv(120), o="j")
    yield went(boundary(-10, None), conv(120), o=z(-10))
    yield went(boundary(-10, "k"), conv(30), o="j")
    # Another offset, the same instant.
    yield went(conv(61), at="2026-10-19T09:00:00-03:00")
    yield went(conv(60), at="2026-10-19T09:00:00-03:00")
    # A naive `at`: TypeError at the first stamp it is ordered against.
    yield went(conv(61), at="2026-10-19T12:00:00")
    yield went(line(type="user"), at="2026-10-19T12:00:00")
    # The year's bounds: `at + 60 s` and `at - 600 s` overflow.
    yield went(conv(1), at="9999-12-31T23:59:30+00:00")
    yield went(at="9999-12-31T23:58:59.999999+00:00")
    yield went(
        line(
            type="system",
            subtype="compact_boundary",
            timestamp="0001-01-01T00:05:00Z",
            uuid="k",
        ),
        line(type="user", timestamp="0001-01-01T00:20:00Z"),
        o="j",
        at="0001-01-01T00:09:00+00:00",
    )
    yield went(
        line(
            type="system",
            subtype="compact_boundary",
            timestamp="0001-01-01T00:05:00Z",
            uuid="k",
        ),
        line(type="user", timestamp="0001-01-01T00:20:00Z"),
        o="k",
        at="0001-01-01T00:09:00+00:00",
    )
    yield went(
        line(type="user", timestamp="0001-01-01T00:20:00Z"),
        o="j",
        at="0001-01-01T00:09:00+00:00",
    )
    yield went(conv(120), NESTED, "\n", o="j") | {"g": "python"}
    yield went(boundary(0, "k"), NESTED, "\n", conv(120), o="j") | {"g": "python"}


def _transcript_cases() -> Iterator[dict[str, Any]]:
    def tr(
        agent_id: str, *tree: Any, p: str | None = TRANSCRIPT, **kw: Any
    ) -> dict[str, Any]:
        row: dict[str, Any] = {"f": "transcript", "p": p, "id": agent_id, **kw}
        if tree:
            row["t"] = list(tree)
        return row

    direct = agent("agent-abc.jsonl", conv(0))
    yield tr("abc", p=None)
    yield tr("abc", p="")
    yield tr("abc")
    yield tr("abc", direct)
    yield tr("agent-abc", direct)
    yield tr("agent-", direct)
    yield tr("agent-agent-abc", direct)
    for refused in ("", "_x", "-x", "a b", "a.b", "a/b", "é", "a" * 129, "abc\n"):
        yield tr(refused, direct)
    yield tr("a" * 128)
    yield tr("A_b-9")
    # Only a workflow's, two workflows (by parts, not text), neither.
    yield tr("abc", agent("agent-abc.jsonl", conv(0), where="s/subagents/workflows/w1"))
    yield tr(
        "abc",
        agent("agent-abc.jsonl", conv(0), where="s/subagents/workflows/a-b"),
        agent("agent-abc.jsonl", conv(0), where="s/subagents/workflows/a"),
    )
    yield tr(
        "abc",
        agent("agent-abc.jsonl", conv(0), where="s/subagents/workflows/b"),
        agent("agent-abc.jsonl", conv(0), where="s/subagents/workflows/a"),
        direct,
    )
    yield tr(
        "abc",
        ["d", "s/subagents/workflows/a/agent-abc.jsonl"],
        agent("agent-abc.jsonl", conv(0), where="s/subagents/workflows/b"),
    )
    yield tr(
        "abc",
        ["l", "s/subagents/workflows/a/agent-abc.jsonl", "@/nowhere"],
        ["d", "s/subagents/workflows/c"],
    )
    yield tr(
        "abc",
        ["l", "s/subagents/agent-abc.jsonl", "@/nowhere"],
        agent("agent-abc.jsonl", conv(0), where="r"),
        ["l", "s/subagents/workflows/a", "@/r"],
    )
    yield tr("abc", ["d", "s/subagents/agent-abc.jsonl"])
    yield tr("abc", f("s/subagents/workflows", "x"))
    yield tr(
        "abc", agent("agent-abc.jsonl", conv(0), where="s/subagents/workflows/.hidden")
    )
    yield tr(
        "abc", agent("agent-abc.jsonl", conv(0), where="s/subagents/workflows/w/deeper")
    )
    # No row names a file in another case: the literal name is found by
    # `lstat`, which a case-insensitive file system (macOS's default)
    # answers for `agent-ABC.jsonl` and Linux does not.
    # The folder: a relative path, `~`, a NUL (ValueError from the scan).
    yield tr("abc", direct, p="s.jsonl")
    yield tr("abc", direct, p="~/s.jsonl", home="@")
    yield tr("", direct, p="~/s.jsonl", home=None)
    # 3.13 raises ValueError from the glob's scan of a path holding a NUL;
    # 3.12 answers the direct path: the row follows the release.
    yield tr("abc", p="@/a\u0000b.jsonl", g="python")
    # A surrogate `os.fsencode` refuses: UnicodeEncodeError from the scan,
    # which encodes before it looks for a NUL.
    yield tr("abc", p="@/a\ud800b.jsonl", g="python")
    yield tr("abc", p="@/s/\ud800\u0000/s.jsonl", g="python")
    yield tr("", p="@/a\u0000b.jsonl")
    # A workflow's link into a folder the process may not search: `is_file`
    # raises PermissionError under 3.11 to 3.13; 3.14 answers False and so
    # the direct path.
    yield tr(
        "abc",
        f("locked/agent-abc.jsonl", conv(0)),
        ["l", "s/subagents/workflows/w/agent-abc.jsonl", "@/locked/agent-abc.jsonl"],
        ["m", "locked"],
        g="python",
    )


def _subagent_cases() -> Iterator[dict[str, Any]]:
    def sa(*tree: Any, p: str | None = TRANSCRIPT, **kw: Any) -> dict[str, Any]:
        row: dict[str, Any] = {"f": "subagent", "p": p, **kw}
        if tree:
            row["t"] = list(tree)
        return row

    explore = meta("agent-a1", line(agentType="Explore"))
    yield sa(p=None)
    yield sa(p="")
    yield sa()
    yield sa(f("s/subagents", "x"))
    yield sa(["d", "s/subagents"])
    yield sa(agent("agent-a1.jsonl", conv(0), boundary(5)), explore)
    yield sa(agent("agent-a1.jsonl", conv(0), boundary(5)))
    yield sa(agent("agent-a1.jsonl", conv(0), boundary(61)), explore)
    yield sa(agent("agent-a1.jsonl", conv(0), boundary(-60, "edge")), explore)
    # Alive: written since the window opened, begun before it closed.
    yield sa(agent("agent-a1.jsonl", conv(-200), boundary(5), mtime=-61), explore)
    yield sa(agent("agent-a1.jsonl", conv(-200), boundary(5), mtime=-60), explore)
    yield sa(
        agent("agent-a1.jsonl", conv(-200), boundary(5), mtime=-60.000001), explore
    )
    yield sa(agent("agent-a1.jsonl", conv(61), boundary(5)), explore)
    yield sa(agent("agent-a1.jsonl", conv(60), boundary(5)), explore)
    yield sa(agent("agent-a1.jsonl", "not json\n", boundary(5)), explore)
    yield sa(agent("agent-a1.jsonl", "\n", conv(90), boundary(5)), explore)
    yield sa(agent("agent-a1.jsonl", "[]\n", boundary(5)), explore)
    yield sa(
        agent("agent-a1.jsonl", line(type="user", timestamp="late"), boundary(5)),
        explore,
    )
    yield sa(
        agent(
            "agent-a1.jsonl",
            '{"timestamp":"' + z(90) + '","x":"',
            ["y", 70_000],
            '"}\n',
            boundary(5),
        )
    )
    yield sa(
        agent(
            "agent-a1.jsonl",
            '{"timestamp":"' + z(90) + '","x":"',
            ["y", 65_500],
            '"}\n',
            boundary(5),
        )
    )
    # A first line of exactly `_HEAD_BYTES`: `readline` reads it whole.
    head = '{"timestamp":"' + z(90) + '","x":"'
    yield sa(
        agent(
            "agent-a1.jsonl",
            head,
            ["y", rb._HEAD_BYTES - len(head) - 2],
            '"}\n',
            boundary(5),
        )
    )
    yield sa(agent("agent-a1.jsonl", boundary(5)), explore)
    # Glob hits whose name `_AGENT_ID` refuses, a folder, a link.
    for name in (
        "agent-.jsonl",
        "agent-_x.jsonl",
        "agent-é.jsonl",
        "agent-x.y.jsonl",
        "Agent-x.jsonl",
    ):
        yield sa(agent(name, conv(0), boundary(5)))
    yield sa(["d", "s/subagents/agent-a1.jsonl"])
    yield sa(
        agent("agent-a1.jsonl", conv(0), boundary(5), where="r"),
        ["l", "s/subagents/agent-a1.jsonl", "@/r/agent-a1.jsonl"],
    )
    yield sa(agent("agent-.hidden.jsonl", conv(0), boundary(5)))
    # Workflows, and the nearest marker; a tie keeps the first by parts.
    yield sa(
        agent(
            "agent-w1.jsonl", conv(0), boundary(-7), where="s/subagents/workflows/run"
        )
    )
    yield sa(
        agent("agent-a1.jsonl", conv(0), boundary(10)),
        agent("agent-b2.jsonl", conv(0), boundary(-3)),
    )
    yield sa(
        agent("agent-a1.jsonl", conv(0), boundary(-5, "a")),
        agent("agent-b2.jsonl", conv(0), boundary(5, "b")),
    )
    yield sa(
        agent("agent-b2.jsonl", conv(0), boundary(-5, "b")),
        agent("agent-a1.jsonl", conv(0), boundary(5, "a")),
    )
    yield sa(
        agent(
            "agent-x1.jsonl",
            conv(0),
            boundary(5, "ab"),
            where="s/subagents/workflows/a-b",
        ),
        agent(
            "agent-x2.jsonl",
            conv(0),
            boundary(-5, "a"),
            where="s/subagents/workflows/a",
        ),
    )
    yield sa(
        agent("agent-z9.jsonl", conv(0), boundary(5, "top")),
        agent(
            "agent-a0.jsonl",
            conv(0),
            boundary(-5, "wf"),
            where="s/subagents/workflows/a",
        ),
    )
    # At most 64 transcripts read, the largest, by name between two of a size.
    many = ["n", "s/subagents/agent-", 65, ".jsonl", [conv(0)], ns(0)]
    yield sa(many, agent("agent-064.jsonl", conv(0), boundary(5)))
    yield sa(many, agent("agent-063.jsonl", conv(0), boundary(5)))
    yield sa(
        many,
        agent("agent-064.jsonl", conv(0), boundary(5)),
        agent("agent-010.jsonl", conv(0), mtime=-100),
    )
    yield sa(
        many,
        agent("agent-064.jsonl", conv(0), boundary(5)),
        agent("agent-010.jsonl", conv(100)),
    )
    yield sa(
        many,
        agent("agent-064.jsonl", conv(0), boundary(5)),
        ["d", "s/subagents/agent-010.jsonl"],
    )
    yield sa(
        ["n", "s/subagents/agent-", 64, ".jsonl", [conv(0), conv(1)], ns(0)],
        agent("agent-000a.jsonl", boundary(5)),
    )
    # `agent-.jsonl` takes a slot before `_AGENT_ID` refuses it.
    yield sa(
        ["n", "s/subagents/agent-", 64, ".jsonl", [conv(0)], ns(0)],
        agent("agent-.jsonl", conv(0)),
        agent("agent-063.jsonl", conv(0), boundary(5)),
    )
    # The agent's name: `.meta.json` read to 64 KiB.
    big = '{"agentType":"Big","pad":"'
    yield sa(
        agent("agent-a1.jsonl", boundary(5)),
        meta("agent-a1", big, ["x", 65_536 - 28], '"}'),
    )
    yield sa(
        agent("agent-a1.jsonl", boundary(5)),
        meta("agent-a1", big, ["x", 65_536 - 27], '"}'),
    )
    for value in ('""', "5", "null", '["x"]', '"Plan"'):
        yield sa(
            agent("agent-a1.jsonl", boundary(5)),
            meta("agent-a1", '{"agentType":' + value + "}"),
        )
    yield sa(agent("agent-a1.jsonl", boundary(5)), meta("agent-a1", "not json"))
    yield sa(agent("agent-a1.jsonl", boundary(5)), meta("agent-a1", '["agentType"]'))
    yield sa(
        agent("agent-a1.jsonl", boundary(5)),
        meta("agent-a1", {"h": "7b226167656e7454797065223a22ff227d"}),
    )
    yield sa(
        agent("agent-a1.jsonl", boundary(5)), ["d", "s/subagents/agent-a1.meta.json"]
    )
    yield sa(
        agent("agent-a1.jsonl", boundary(5), where="s/subagents/workflows/r"),
        f("s/subagents/workflows/r/agent-a1.meta.json", line(agentType="Wf")),
        explore,
    )
    # The folder through `~`, a relative path, another offset.
    yield sa(agent("agent-a1.jsonl", boundary(5)), explore, p="~/s.jsonl", home="@")
    yield sa(agent("agent-a1.jsonl", boundary(5)), explore, p="s.jsonl")
    yield sa(
        agent("agent-a1.jsonl", conv(0), boundary(5)), at="2026-10-19T07:00:00-05:00"
    )
    # The year's bounds: `at - 60 s` overflows before any read.
    yield sa(["d", "s/subagents"], at="0001-01-01T00:00:30+00:00")
    yield sa(at="0001-01-01T00:00:30+00:00")
    yield sa(
        agent("agent-a1.jsonl", conv(0), boundary(5)), at="9999-12-31T23:59:30+00:00"
    )
    # A first line or a `.meta.json` nested past the decoder's depth.
    yield sa(agent("agent-a1.jsonl", NESTED, "\n", boundary(5)), g="python")
    yield sa(agent("agent-a1.jsonl", boundary(5)), meta("agent-a1", NESTED), g="python")
    # The subagents folder reached through a folder the process may not
    # search: `is_dir` raises PermissionError under 3.11 to 3.13; 3.14
    # answers False and so None.
    yield sa(
        f("locked/s/subagents/agent-a1.jsonl", conv(0), boundary(5)),
        ["m", "locked"],
        p="@/locked/s.jsonl",
        g="python",
    )
    # A name past NAME_MAX: `is_dir` raises OSError (ENAMETOOLONG) under
    # 3.11 to 3.13; 3.14 answers None.
    yield sa(p="@/" + "n" * (NAME_MAX + 1) + ".jsonl", g="python")


def _long_name_cases() -> Iterator[dict[str, Any]]:
    """`_marker_near` of a transcript whose name is past ``NAME_MAX``:
    `is_file` raises OSError (ENAMETOOLONG) under 3.11 to 3.13; 3.14
    answers False and so None."""
    yield {"f": "marker", "p": "@/" + "n" * (NAME_MAX + 1) + ".jsonl", "g": "python"}
    yield {"f": "marker", "p": "@/" + "n" * (NAME_MAX - 6) + ".jsonl", "g": "python"}


def _cases() -> Iterator[dict[str, Any]]:
    yield from _folder_cases()
    yield from _marker_cases()
    yield from _went_cases()
    yield from _transcript_cases()
    yield from _subagent_cases()
    yield from _long_name_cases()


def _content(pieces: list[Any]) -> bytes:
    out = b""
    for piece in pieces:
        if isinstance(piece, str):
            out += piece.encode()
        elif isinstance(piece, list):
            out += piece[0].encode() * piece[1]
        else:
            out += bytes.fromhex(piece["h"])
    return out


def _build(root: Path, tree: list[Any]) -> None:
    def put(rel: str, data: bytes, mtime: int) -> None:
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        os.utime(path, ns=(mtime, mtime))

    for entry in tree:
        kind = entry[0]
        if kind == "d":
            if (root / entry[1]).is_file():
                (root / entry[1]).unlink()
            (root / entry[1]).mkdir(parents=True, exist_ok=True)
        elif kind == "f":
            put(entry[1], _content(entry[2]), entry[3])
        elif kind == "n":
            for i in range(entry[2]):
                put(f"{entry[1]}{i:03d}{entry[3]}", _content(entry[4]), entry[5])
        elif kind == "l":
            path = root / entry[1]
            path.parent.mkdir(parents=True, exist_ok=True)
            os.symlink(entry[2].replace("@", str(root)), path)
    for entry in tree:
        if entry[0] == "m":
            (root / entry[1]).chmod(0)


def _unlock(root: Path, tree: list[Any]) -> None:
    """Give the folders `_build` set to mode 000 their search back."""
    for entry in tree:
        if entry[0] == "m":
            (root / entry[1]).chmod(0o700)


class _Pw:
    def __init__(self, home: str) -> None:
        self.pw_dir = home


def _call(case: dict[str, Any], root: str) -> Any:
    def at(text: str) -> str:
        return text.replace("@", root)

    p = case.get("p")
    path = None if p is None else at(p)
    stamp = datetime.fromisoformat(case.get("at", AT_S))
    which = case["f"]
    if which == "folder":
        folder = rb._subagents_folder(path)
        return None if folder is None else str(folder)
    if which == "marker":
        marker = rb._marker_near(path, stamp)
        return None if marker is None else [marker.key, marker.at.isoformat()]
    if which == "went":
        return rb._session_went_on(path, stamp, case.get("o"))
    if which == "transcript":
        return rb._subagent_transcript(path, case["id"])
    found = rb._subagent_marker_near(path, stamp)
    if found is None:
        return None
    sub, marker = found
    return [
        sub.agent_id,
        sub.agent_type,
        sub.found_by,
        marker.key,
        marker.at.isoformat(),
    ]


def _run(case: dict[str, Any], root: Path) -> dict[str, Any]:
    text = str(root)
    _build(root, case.get("t", []))
    users = {k: v.replace("@", text) for k, v in case.get("users", {}).items()}

    def getpwnam(name: str) -> _Pw:
        if name not in users:
            raise KeyError(name)
        return _Pw(users[name])

    home = case.get("home")

    def getpwuid(uid: int) -> _Pw:
        if home is None:
            raise KeyError(uid)
        return _Pw(home.replace("@", text))

    environ = {k: v for k, v in os.environ.items() if k != "HOME"}
    if home is not None and "home" in case:
        environ["HOME"] = home.replace("@", text)
    os.chdir(root)
    with (
        mock.patch.dict(os.environ, environ, clear=True),
        mock.patch("pwd.getpwnam", getpwnam),
        mock.patch("pwd.getpwuid", getpwuid),
    ):
        try:
            answer = _call(case, text)
        except Exception as exc:  # noqa: BLE001 - the class is the answer
            return {"x": type(exc).__name__}
        finally:
            _unlock(root, case.get("t", []))
    if isinstance(answer, str):
        return text_field("r", answer.replace(text, "@"))
    if isinstance(answer, list):
        return {
            "r": [a.replace(text, "@") if isinstance(a, str) else a for a in answer]
        }
    return {"r": answer}


def _row(case: dict[str, Any], answer: dict[str, Any]) -> dict[str, Any]:
    row: dict[str, Any] = {"f": case["f"]}
    if "p" in case:
        p = case["p"]
        row.update({"p": None} if p is None else text_field("p", p))
    for key in ("at", "o", "home", "users", "t"):
        if key in case:
            row[key] = case[key]
    if "id" in case:
        row.update(text_field("id", case["id"]))
    row.update(answer)
    return row


def _file(gate: str) -> bytes:
    refuse_root()
    rows: list[dict[str, Any]] = []
    saved = os.getcwd()
    try:
        with tempfile.TemporaryDirectory() as raw:
            base = Path(os.path.realpath(raw))
            for i, case in enumerate(c for c in _cases() if c.get("g", "") == gate):
                root = base / f"r{i}"
                root.mkdir()
                rows.append(_row(case, _run(case, root)))
    finally:
        os.chdir(saved)
    name = "recall_brief_reads_posix" + (f"_{gate}" if gate else "")
    header = {
        "fixture": name,
        "cases": len(rows),
        "at": AT_S,
        "window": rb.COMPACT_MARKER_WINDOW_SECONDS,
        "hook": rb.HOOK_TIMEOUT_SECONDS,
        "read": rb.SUBAGENT_TRANSCRIPTS_READ,
        "head": rb._HEAD_BYTES,
        "wait": rb.SUBAGENT_WAIT_SECONDS,
        "agent_id": rb._AGENT_ID.pattern,
    }
    return jsonl([header, *rows])


def generate() -> dict[str, bytes]:
    return {"recall_brief_reads_posix.jsonl": _file("")}


def generate_python() -> dict[str, bytes]:
    return {"recall_brief_reads_posix_python.jsonl": _file("python")}
