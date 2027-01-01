"""Fixtures: the migration's report and its pure text helpers
(``membership_migrate_report.jsonl``, ``membership_migrate_report_python.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/membership_migrate``. This pins the
module's constants, `RootDecision`, `RootlessHome`, `LegacyQuestion`,
`MigrationTotals` and `MigrationReport` (``homed``, ``to_dict``,
``lines``), and `_basename`, `_origin`, `_text`, `_id_order`,
`_repository_name`, `_shas` and `_json_list`.

Every value is `_common.neutral`'s description. A line is ``{"f":
function, "a": [args], "o": answer}``; ``o`` is ``{"raised": class}``
where the reference raised. A report case is ``{"f": "report", "a":
report, "o": {"homed", "to_dict", "lines"}}``, the report given as its
fields (``roots``, ``rootless`` and ``proposals`` as lists of field
dicts). `_basename` reads ``os.path.basename``, the host's; its rows
carry the answer with it set to `posixpath`'s (``posix``) and to
`ntpath` (``nt``), both pure Python on every host, so the file is the
same everywhere. A text with a backslash is written as code points.

``membership_migrate_report_python.jsonl`` is gated on the Python
release: `_origin` and `_json_list` of JSON nested past 1,000 levels,
where the decoder stops recursing as the release, the system and the
caller's own stack depth decide (3.14 on Linux reads 100,000 levels; under
3.13 a text nested 9,998 deep reads alone and raises under pytest, so no
case lies within a few hundred levels of the limit). The ungated file nests 900 levels
at most, which every release reads. No case holds malformed JSON within a
few levels of the decoder's limit: there CPython 3.13 raises RecursionError
for some errors and ValueError for others (the error's own construction
meets the limit), which `json.loads` of the crate does not follow (see the
native README). A deep answer is written as
``{"t": "chain"}`` (`_chain`).

`generate_leaves` writes ``membership_migrate_leaves.jsonl`` (not gated):
the run's leaves, unit membership_migrate-1b. A header line, then one
line per case ``{"k": kind, ...}``: ``shapes`` (each of `_Record`,
`_Decision`, `_Live`, `_Probe` as its fields in order with their
defaults), ``instances`` (each shape built from distinct positional
arguments, ``a`` each `neutral`, and every field's value read back by
name), ``move_targets`` (the `Counter`'s items, the decided roots as
``[path, state, checkout]``, the live paths; the answer's items in
order), ``commit_sets`` (each record's strong and weak commits),
``held`` (both holder maps as nested ``[key, value]`` lists in their
order; `_held_counts`' items and `_held_anywhere`) and ``remote_keys``
over hosted URLs, scp forms and records naming no repository (each
origin `neutral`). A set is written sorted. No case names a local path:
those keys read the file system. Three key cases hold text past ASCII
(U+00D6, U+017F, U+212A); they stay ungated because the lower-case and
case-insensitive mappings they read have not changed since Unicode 3.0.

`generate_leaves_posix` writes ``membership_migrate_leaves_posix.jsonl``
(POSIX only: links on disk): `_remote_keys` over file URLs and local
paths, relative ones taken from the root, each case in a fresh scratch
folder written ``@`` (`gen_location_leaves`' trees and scrub).
"""

from __future__ import annotations

import dataclasses
import hashlib
import ntpath
import posixpath
from collections import Counter
from typing import Any
from unittest import mock

from bettermemory import membership_migrate as mm
from bettermemory import membership_migrate_leaves as leaves

from ._common import jsonl, neutral
from .gen_location_leaves import _build, _scratch

_FILE = "membership_migrate_report.jsonl"
_PYTHON = "membership_migrate_report_python.jsonl"
_LEAVES = "membership_migrate_leaves.jsonl"
_LEAVES_POSIX = "membership_migrate_leaves_posix.jsonl"


def _n(value: Any) -> Any:
    """`neutral`, with a text that holds a backslash as code points."""
    if isinstance(value, str) and "\\" in value:
        return {"t": "str", "v_cps": [ord(c) for c in value]}
    if isinstance(value, (list, tuple)):
        kind = "tuple" if isinstance(value, tuple) else "list"
        return {"t": kind, "v": [_n(v) for v in value]}
    if isinstance(value, dict):
        return {"t": "dict", "v": [[_n(k), _n(v)] for k, v in value.items()]}
    return neutral(value)


def _chain(value: Any) -> Any:
    """A value nested deeper than 16 levels, each level a list of one item
    or a dict of one entry, as ``{"t": "chain", "kinds": [...], "leaf":
    leaf}``, outermost first: each kind ``"l"`` or the dict's one key,
    written as runs ``[kind, count]``.
    Walked without recursion; anything else is `_n`'s."""
    kinds: list[str] = []
    v = value
    while True:
        if isinstance(v, list) and len(v) == 1:
            kinds.append("l")
            v = v[0]
        elif isinstance(v, dict) and len(v) == 1:
            ((k, v),) = v.items()
            kinds.append(k)
        else:
            break
    if len(kinds) <= 16:
        return _n(value)
    runs: list[list[Any]] = []
    for k in kinds:
        if runs and runs[-1][0] == k:
            runs[-1][1] += 1
        else:
            runs.append([k, 1])
    return {"t": "chain", "kinds": runs, "leaf": _n(v)}


def _call(f: Any, *args: Any) -> Any:
    try:
        answer = f(*args)
    except RecursionError:
        return {"raised": "RecursionError"}
    return _chain(answer)


def _constants() -> dict[str, Any]:
    return {
        "f": "constants",
        "o": _n(
            {
                "LIVE": mm.LIVE,
                "GONE": mm.GONE,
                "REPLACED": mm.REPLACED,
                "UNREACHABLE": mm.UNREACHABLE,
                "RULE_PREFIX": mm.RULE_PREFIX,
                "LEGACY_REASON": mm.LEGACY_REASON,
                "MIGRATED": mm.MIGRATED,
                "_RECORD_TABLES": [list(t) for t in mm._RECORD_TABLES],
                "_RECORD_KINDS": list(mm._RECORD_KINDS),
                "_PROBE_BUDGET": mm._PROBE_BUDGET,
                "_PROBE_WORKERS": mm._PROBE_WORKERS,
            }
        ),
    }


_BASENAMES = [
    "",
    "/",
    "//",
    "/a",
    "/a/b",
    "/a/b/",
    "/a/b//",
    "a",
    "a/",
    "a/b",
    "a\\b",
    "a\\b\\",
    "\\",
    "C:",
    "C:/",
    "C:\\",
    "C:\\x",
    "C:x",
    "C:x/y",
    "c:/Data/x",
    "1:x",
    "\u00e9:x",
    ":x",
    "//server",
    "//server/",
    "//server/share",
    "//server/share/",
    "//server/share/x",
    "//server/share/x/y",
    "//?/UNC/server/share/x",
    "//?/unc/server/share",
    "//?/UnC/s/sh/z",
    "//./device/x",
    "//?/C:/x",
    "///x",
    "/C:/x",
    "x:",
    "\u00e9",
    "/a/\ud800",
    "/a/b c/",
    "/.git",
]


def _basename_rows() -> list[dict[str, Any]]:
    rows = []
    for p in _BASENAMES:
        answers = {}
        for key, flavour in (("posix", posixpath), ("nt", ntpath)):
            with mock.patch.object(leaves, "basename", flavour.basename):
                answers[key] = _n(leaves._basename(p))
        rows.append({"f": "basename", "a": [_n(p)], **answers})
    return rows


class Rep:
    """A long text as a recipe: the pieces repeated, joined, written
    ``{"t": "rep", "v": [[piece, count], ...]}``."""

    def __init__(self, *runs: tuple[str, int]) -> None:
        self.runs = runs
        self.text = "".join(piece * count for piece, count in runs)


def _arg(value: Any) -> Any:
    if isinstance(value, Rep):
        return {"t": "rep", "v": [list(r) for r in value.runs]}
    return _n(value)


def _raw(value: Any) -> Any:
    return value.text if isinstance(value, Rep) else value


_ORIGINS: list[Any] = [
    None,
    "",
    0,
    1,
    0.0,
    True,
    False,
    [],
    [1],
    {},
    {"a": 1},
    (),
    "{}",
    '{"a": 1}',
    '{"a": 1, "a": 2}',
    "[]",
    "[1]",
    "1",
    "null",
    '"x"',
    "{",
    "not json",
    " {} ",
    '{"x": "\\ud800"}',
    "NaN",
    '{"n": NaN}',
    Rep(("1", 4300)),
    Rep(("1", 4301)),
    Rep(("[", 900), ("]", 900)),
    Rep(('{"a":', 900), ("1", 1), ("}", 900)),
]


def _deep_texts() -> list[Rep]:
    return [
        Rep(("[", 1500), ("]", 1500)),
        Rep(('{"a":', 1500), ("1", 1), ("}", 1500)),
        Rep(("[", 100_000)),
        Rep(("[", 100_000), ("]", 100_000)),
    ]


def _helper_rows() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    for raw in _ORIGINS:
        rows.append(
            {"f": "origin", "a": [_arg(raw)], "o": _call(leaves._origin, _raw(raw))}
        )
        rows.append(
            {
                "f": "json_list",
                "a": [_arg(raw)],
                "o": _call(leaves._json_list, _raw(raw)),
            }
        )
    origins = [
        None,
        {},
        {"k": "v"},
        {"k": " v "},
        {"k": ""},
        {"k": "   "},
        {"k": "\u00a0\u3000"},
        {"k": "\u200b"},
        {"k": "\x1c"},
        {"k": 1},
        {"k": None},
        {"k": ["v"]},
        {"k": True},
        {"other": "v"},
        {"k": "\ud800"},
    ]
    for o in origins:
        for key in ("k", "K", ""):
            rows.append(
                {"f": "text", "a": [_n(o), _n(key)], "o": _n(leaves._text(o, key))}
            )
    for i in ("", "P1", "P9", "P10", "P\ud800", "\u00e9\u00e9"):
        rows.append({"f": "id_order", "a": [_n(i)], "o": _n(list(leaves._id_order(i)))})
    keys = [
        "",
        "github.com/acme/app",
        "github.com/acme/app.git",
        "github.com/acme/app.git/",
        "github.com/acme/app.git.git",
        "github.com/acme/.git",
        ".git",
        "local:",
        "local:/a/b",
        "local:/a/b.git",
        "local:local:x",
        "LOCAL:/a/b",
        "local:\\a\\b",
        "a\\b.git",
        "/",
        "///",
        "local:///",
        "x/",
        "app.GIT",
        "app.git ",
        "a/b/\ud800",
    ]
    for k in keys:
        rows.append(
            {"f": "repository_name", "a": [_n(k)], "o": _n(leaves._repository_name(k))}
        )
    sha_sets: list[list[Any]] = [
        [],
        ["abcd", "abc", "ABCD", " abcd ", "abcg", "0123456789"],
        ["a" * 64, "a" * 65, "a" * 63, "a" * 4],
        [1, None, ("abcd",), ["abcd"], 0xABCD, 1.5, "dead\n", "\u00a0beef\u3000"],
        ["\u0430bcd", "\uff41bcd", "abcd\u200b", "\u212abcd", "ABCD\u0130"],
        ["", "    ", "abcd", "ABCD", "abcd"],
        ["12 34", "1234\x00", "\x1c1234\x1f", "deadbeef" * 8],
    ]
    for vs in sha_sets:
        rows.append({"f": "shas", "a": [_n(vs)], "o": _n(sorted(leaves._shas(vs)))})
    return rows


_SWEEP_ALPHABET = "0123456789abcdefABCDEFgG \n\t\u00a0\u212a"
_SWEEP_COUNT = 20_000


def _sweep_texts() -> list[str]:
    """The seeded texts of the `_shas` sweep: a 64-bit LCG (multiplier
    6364136223846793005, increment 1442695040888963407, seed 1), each draw
    its high 31 bits; a length below 71, then each code point from
    `_SWEEP_ALPHABET`."""
    x = 1
    mask = (1 << 64) - 1

    def draw() -> int:
        nonlocal x
        x = (x * 6364136223846793005 + 1442695040888963407) & mask
        return x >> 33

    out = []
    for _ in range(_SWEEP_COUNT):
        n = draw() % 71
        out.append(
            "".join(_SWEEP_ALPHABET[draw() % len(_SWEEP_ALPHABET)] for _ in range(n))
        )
    return out


def _sweep_row() -> dict[str, Any]:
    """Each sweep text alone through `_shas`: the answer's one member or
    nothing, a line each, SHA-256 of the lines in order."""
    digest = hashlib.sha256()
    for t in _sweep_texts():
        got = sorted(leaves._shas([t]))
        digest.update(((got[0] if got else "-") + "\n").encode())
    return {
        "f": "shas_sweep",
        "alphabet": _n(_SWEEP_ALPHABET),
        "n": _SWEEP_COUNT,
        "sha256": digest.hexdigest(),
    }


def _fields(obj: Any) -> dict[str, Any]:
    return {f.name: getattr(obj, f.name) for f in dataclasses.fields(obj)}


def _report_case(report: mm.MigrationReport) -> dict[str, Any]:
    args = {
        "dry_run": report.dry_run,
        "kept": report.kept,
        "machine": report.machine,
        "roots": [_fields(r) for r in report.roots],
        "rootless": [_fields(r) for r in report.rootless],
        "proposals": [_fields(p) for p in report.proposals],
        "totals": _fields(report.totals),
        "homes_by_rule": dict(report.homes_by_rule),
        "remint": list(report.remint),
    }
    return {
        "f": "report",
        "a": _n(args),
        "o": {
            "homed": report.homed,
            "to_dict": _n(report.to_dict()),
            "lines": _n(report.lines()),
        },
    }


def _reports() -> list[mm.MigrationReport]:
    root = mm.RootDecision(
        path="/w/app",
        state=mm.LIVE,
        project="P1",
        project_name="app",
        checkout="C1",
        rule="migration:root",
        memories=3,
        episodes=2,
        tombstones=1,
    )
    gone = mm.RootDecision(
        path='/w/"odd"\nname\u202e',
        state=mm.GONE,
        project="P10",
        project_name="",
        checkout=None,
        rule="migration:gone",
        memories=0,
        episodes=0,
        tombstones=0,
        recorded=7,
        held={"C9": 2, "C10": 5, "C2": 0, "\u00e9": 1},
    )
    empty_checkout = dataclasses.replace(
        root, checkout="", project_name="a \u201cq\u201d"
    )
    held_one = dataclasses.replace(root, held={"C1": 1}, recorded=1)
    rootless = mm.RootlessHome(
        record="M1",
        kind="memory",
        cwd="/w/app/sub",
        root="/w/app",
        project="P1",
        checkout="C1",
        rule="migration:cwd_in_root",
    )
    carried = mm.RootlessHome(
        record="E2",
        kind="episode",
        cwd="C:\\w\\x",
        root="github.com/acme/app",
        project="P3",
        checkout=None,
        rule="migration:remote_ambiguous",
        carriers=("P3", "P2", "P3"),
    )
    blank = dataclasses.replace(rootless, checkout="", cwd="", root="\ud800")
    question = mm.LegacyQuestion(
        proposal="Q1",
        checkout="C1",
        at="/w/app",
        legacy_project="L1",
        root="/w/old",
        line="the records may belong here",
    )
    odd_question = dataclasses.replace(question, at="\x00\x7f\u2028", line="a\nb")
    totals = mm.MigrationTotals(*range(1, 13))
    big = mm.MigrationTotals(
        memory_homes=2**40, tombstone_homes=-3, episode_homes=2**40
    )
    return [
        mm.MigrationReport(dry_run=False, kept="committed", machine="m1"),
        mm.MigrationReport(dry_run=True, kept="rolled back", machine=""),
        mm.MigrationReport(
            dry_run=True,
            kept="",
            machine="m\ud800",
            roots=(root, gone, empty_checkout, held_one),
            rootless=(rootless, carried, blank),
            proposals=(question, odd_question),
            totals=totals,
            homes_by_rule={"migration:root": 3, "migration:cwd": 1, "Z": 0, "a": -1},
            remint=("C2", "C1", ""),
        ),
        mm.MigrationReport(
            dry_run=False,
            kept="committed",
            machine="m1",
            roots=(gone,),
            totals=big,
            remint=("C\u00e9",),
        ),
    ]


def generate() -> dict[str, bytes]:
    """``membership_migrate_report.jsonl``: not gated."""
    rows: list[dict[str, Any]] = [_constants()]
    rows += _basename_rows()
    rows += _helper_rows()
    rows.append(_sweep_row())
    rows += [_report_case(r) for r in _reports()]
    return {_FILE: jsonl(rows)}


def generate_python() -> dict[str, bytes]:
    """``membership_migrate_report_python.jsonl``: gated on the Python
    release (where the JSON decoder stops recursing)."""
    rows: list[dict[str, Any]] = []
    for raw in _deep_texts():
        rows.append(
            {"f": "origin", "a": [_arg(raw)], "o": _call(leaves._origin, _raw(raw))}
        )
        rows.append(
            {
                "f": "json_list",
                "a": [_arg(raw)],
                "o": _call(leaves._json_list, _raw(raw)),
            }
        )
    return {_PYTHON: jsonl(rows)}


# ---------------------------------------------------------------------------
# The run's leaves (membership_migrate_leaves.jsonl, _posix)
# ---------------------------------------------------------------------------


def _default(f: dataclasses.Field[Any]) -> Any:
    """A field's default: null for none, ``["value", v]``, or the kind and
    the value of its factory (``["set", sorted]``, ``["dict", items]``)."""
    if isinstance(f.default, frozenset):
        return ["set", sorted(f.default)]
    if f.default is not dataclasses.MISSING:
        return ["value", neutral(f.default)]
    if f.default_factory is not dataclasses.MISSING:
        made = f.default_factory()
        if isinstance(made, set):
            return ["set", sorted(made)]
        return ["dict", [[k, v] for k, v in made.items()]]
    return None


def _shapes() -> dict[str, Any]:
    return {
        "k": "shapes",
        "o": [
            [cls.__name__, [[f.name, _default(f)] for f in dataclasses.fields(cls)]]
            for cls in (leaves._Record, leaves._Decision, leaves._Live, leaves._Probe)
        ],
    }


#: Each shape and the positional arguments it is built from, every one
#: distinct, so a constructor taking two of them in the other order shows.
_INSTANCES: list[tuple[Any, tuple[Any, ...]]] = [
    (
        leaves._Record,
        ("M1", "memory", "memories", {"repo": "https://h.example/o/r"}, "t1", "t2"),
    ),
    (leaves._Decision, ("/p", "live", "P1", "K1", "rule")),
    (leaves._Decision, ("/q", "gone", "P2", None, "why")),
    (leaves._Live, ("K1", "/p", None)),
    (leaves._Probe, ("live",)),
]


def _field_value(value: Any) -> Any:
    """A field's value: ``["set", sorted]`` or ``["value", neutral]``."""
    if isinstance(value, set | frozenset):
        return ["set", sorted(value)]
    return ["value", neutral(value)]


def _instances() -> dict[str, Any]:
    built = [(cls, args, cls(*args)) for cls, args in _INSTANCES]
    return {
        "k": "instances",
        "a": [[cls.__name__, [neutral(a) for a in args]] for cls, args, _ in built],
        "o": [
            [
                cls.__name__,
                [
                    [f.name, _field_value(getattr(made, f.name))]
                    for f in dataclasses.fields(made)
                ],
            ]
            for cls, _, made in built
        ],
    }


#: (root, moves [(from, to, count)], decided {to: (state, checkout)},
#: live paths {path: checkout}).
_MOVES: list[tuple[str, list[tuple[str, str, int]], dict[str, Any], dict[str, str]]] = [
    ("/r", [], {}, {}),
    ("/r", [("/r", "/live", 2)], {}, {"/live": "K1"}),
    # A move from another root is not counted.
    ("/r", [("/other", "/live", 5), ("/r", "/live", 1)], {}, {"/live": "K1"}),
    # A root decided LIVE counts to its own checkout, before the live path.
    ("/r", [("/r", "/d", 3)], {"/d": ("live", "K2")}, {"/d": "K9"}),
    # A decided root that is not LIVE falls to the live path, or nothing.
    ("/r", [("/r", "/d", 3)], {"/d": ("gone", "K2")}, {"/d": "K9"}),
    ("/r", [("/r", "/d", 3)], {"/d": ("gone", "K2")}, {}),
    ("/r", [("/r", "/d", 3)], {"/d": ("LIVE", "K2")}, {}),
    # LIVE with no checkout falls to the live path; an empty checkout counts.
    ("/r", [("/r", "/d", 3)], {"/d": ("live", None)}, {"/d": "K9"}),
    ("/r", [("/r", "/d", 3)], {"/d": ("live", None)}, {}),
    ("/r", [("/r", "/d", 3)], {"/d": ("live", "")}, {}),
    # The counts in the order the moves first reach each checkout.
    (
        "/r",
        [("/r", "/a", 1), ("/r", "/b", 2), ("/r", "/c", 4), ("/r", "/a", 6)],
        {"/a": ("live", "K2")},
        {"/b": "K1", "/c": "K2"},
    ),
    # A zero count still makes an entry; a negative one is added.
    ("/r", [("/r", "/x", 0)], {}, {"/x": "K1"}),
    ("/r", [("/r", "/x", -2), ("/r", "/y", 1)], {}, {"/x": "K1", "/y": "K1"}),
    ("/r", [("/r", "/r", 2)], {"/r": ("live", "K3")}, {}),
    # Roots and paths compared as spelled.
    ("/r", [("/R", "/live", 1), ("/r/", "/live", 1)], {}, {"/live": "K1"}),
    ("/r/", [("/r", "/live", 1)], {}, {"/live": "K1"}),
    ("/r", [("/r", "/Live", 1)], {}, {"/live": "K1"}),
    ("", [("", "/live", 9)], {}, {"/live": "K1"}),
]

#: Each record's (strong, weak) commits.
_COMMITS: list[list[tuple[list[str], list[str]]]] = [
    [],
    [(["a1"], [])],
    [([], ["b1"])],
    [(["a1"], ["a1", "b1"])],
    [(["a1"], []), ([], ["a1"])],
    [(["a1", "a2"], ["b1"]), (["a3"], ["a2", "b2"]), ([], ["b1"])],
    [([], ["b2", "b1"]), (["c1"], ["c1"])],
]

_Holders = dict[str, dict[str, set[str]]]
_HELD: list[tuple[_Holders, _Holders]] = [
    ({}, {}),
    ({"P1": {"K1": {"c1", "c2"}}}, {}),
    ({}, {"P1": {"K1": {"c1"}}}),
    (
        {"P1": {"K1": {"c1"}, "K2": {"c2", "c3"}}},
        {"P2": {"K3": {"c4"}}, "P1": {"K1": {"c1", "c5"}}},
    ),
    ({"P1": {"K2": set()}}, {"P2": {"K1": {"x"}}}),
    ({"P2": {"K9": {"a"}}, "P1": {"K1": {"a"}}}, {"P1": {"K9": {"b"}}}),
    ({"P1": {"K1": {"a", "b"}}, "P2": {"K1": {"b", "c"}}}, {"P3": {"K1": {"a"}}}),
]

#: (root, origins): hosted URLs, scp forms and blanks only.
_REMOTES: list[tuple[str, list[Any]]] = [
    ("/w/app", []),
    ("/w/app", [None]),
    ("/w/app", [{}]),
    (
        "/w/app",
        [{"repo": None}, {"repo": ""}, {"repo": "   "}, {"repo": 5}, {"repo": ["x"]}],
    ),
    ("/w/app", [{"repo": "https://GitHub.com/Acme/App.git"}]),
    (
        "/w/app",
        [
            {"repo": "https://github.com/acme/app"},
            {"repo": "git@github.com:acme/app.git"},
            {"repo": "ssh://git@github.com:22/acme/app.git/"},
        ],
    ),
    # ENG-346: an scp form whose path starts with a port-like segment
    # keeps it, where the URL form drops the port.
    (
        "/w/app",
        [
            {"repo": "github.com:22/acme/app.git"},
            {"repo": "ssh://github.com:22/acme/app.git"},
        ],
    ),
    ("/w/app", [{"repo": "  https://h.example/o/r  "}]),
    # ENG-265's leaf: records naming no repository give no key.
    ("/w/app", [{"repo": "https://a.example/o/r"}, {"branch": "main"}, None]),
    # A scheme starting with U+017F or U+212A is none, as git reads it.
    ("/w/app", [{"repo": "\u017fsh://host/o/r"}, {"repo": "\u212ax://Host2/O/R"}]),
    ("/w/app", [{"repo": "https://H\u00d6ST/\u00d6/R.GIT"}]),
    ("/w/app", [{"repo": "user@host:path/to.git"}, {"repo": "a@b@host:x"}]),
    ("/w/app", [{"repo": "x+y.z-w://user@Host:8080/a/b/"}]),
    (
        "/w/app",
        [{"other": "https://x.example/a"}, {"repo": "https://x.example/a", "repo2": 1}],
    ),
]

#: (root, origins) over `_POSIX_TREE` in a fresh folder ``@``.
_POSIX_TREE = [["d", "a/repo"], ["l", "link", "a/repo"], ["d", "b"]]
_REMOTES_POSIX: list[tuple[str, list[Any]]] = [
    ("@", [{"repo": "@/a/repo"}]),
    ("@", [{"repo": "@/link"}, {"repo": "@/a/repo"}]),
    ("@", [{"repo": "link"}]),
    ("@/a", [{"repo": "./repo"}, {"repo": "../link"}]),
    ("@/a/", [{"repo": "repo"}]),
    ("@", [{"repo": "file://@/link"}]),
    ("@", [{"repo": "file://host@/a/repo"}]),
    ("@", [{"repo": "file://@/a%2Frepo"}]),
    ("@", [{"repo": "FILE://@/link"}]),
    ("@", [{"repo": "@/missing/x"}]),
    (
        "@",
        [
            {"repo": "https://github.com/acme/app"},
            {"repo": "@/link"},
            None,
            {"repo": "  "},
        ],
    ),
    ("@", [{"repo": "\\x"}]),
    ("@", [{"repo": "C:/x"}]),
    ("@", [{"repo": "."}]),
    ("@", [{"repo": "./"}]),
    ("@/link", [{"repo": "."}]),
    ("@/link", [{"repo": "../b"}]),
    ("@", [{"repo": "  @/link/  "}]),
    ("@", [{"repo": "file://@/link"}, {"repo": "@/link"}, {"repo": "link"}]),
    ("@", [{"repo": "@/b"}, {"repo": "b/"}, {"repo": "@//b"}]),
]


def _record(origin: Any, strong: Any = (), weak: Any = ()) -> leaves._Record:
    rec = leaves._Record("M1", "memory", "memories", origin, "t1", "t2")
    rec.strong |= set(strong)
    rec.weak |= set(weak)
    return rec


def _move_row(
    root: str,
    spec: list[tuple[str, str, int]],
    decided: dict[str, Any],
    live: dict[str, str],
) -> dict[str, Any]:
    moves: Counter[tuple[str, str]] = Counter()
    for a, b, n in spec:
        moves[(a, b)] += n
    made = {
        b: leaves._Decision(b, state, "P1", checkout, "rule")
        for b, (state, checkout) in decided.items()
    }
    got = leaves._move_targets(root, moves, made, live)
    return {
        "k": "move_targets",
        "root": root,
        "moves": [[a, b, n] for (a, b), n in moves.items()],
        "decided": [[b, state, checkout] for b, (state, checkout) in decided.items()],
        "live": [[p, k] for p, k in live.items()],
        "o": [[k, n] for k, n in got.items()],
    }


def _commit_row(spec: list[tuple[list[str], list[str]]]) -> dict[str, Any]:
    strong, weak = leaves._commit_sets([_record(None, s, w) for s, w in spec])
    return {
        "k": "commit_sets",
        "recs": [[sorted(s), sorted(w)] for s, w in spec],
        "o": [sorted(strong), sorted(weak)],
    }


def _holders(found: _Holders) -> list[Any]:
    return [
        [p, [[k, sorted(got)] for k, got in per.items()]] for p, per in found.items()
    ]


def _held_row(by_strong: _Holders, by_weak: _Holders) -> dict[str, Any]:
    return {
        "k": "held",
        "by_strong": _holders(by_strong),
        "by_weak": _holders(by_weak),
        "counts": [[k, n] for k, n in leaves._held_counts(by_strong, by_weak).items()],
        "anywhere": sorted(leaves._held_anywhere(by_strong, by_weak)),
    }


def _keys_row(root: str, origins: list[Any]) -> dict[str, Any]:
    recs = [_record(o) for o in origins]
    return {
        "k": "remote_keys",
        "root": root,
        "origins": [neutral(o) for o in origins],
        "o": sorted(leaves._remote_keys(recs, root)),
    }


def generate_leaves() -> dict[str, bytes]:
    """``membership_migrate_leaves.jsonl``: not gated."""
    rows: list[dict[str, Any]] = [_shapes(), _instances()]
    rows += [_move_row(*case) for case in _MOVES]
    rows += [_commit_row(case) for case in _COMMITS]
    rows += [_held_row(*case) for case in _HELD]
    rows += [_keys_row(*case) for case in _REMOTES]
    header = {"fixture": "membership_migrate_leaves", "cases": len(rows)}
    return {_LEAVES: jsonl([header, *rows])}


def _scrubbed(value: Any, root: str) -> Any:
    if isinstance(value, dict):
        return {k: _scrubbed(v, root) for k, v in value.items()}
    if isinstance(value, str):
        return value.replace("@", root)
    return value


def generate_leaves_posix() -> dict[str, bytes]:
    """``membership_migrate_leaves_posix.jsonl``: POSIX only (links on
    disk; ``POSIX_ONLY`` in `generate`)."""
    rows: list[dict[str, Any]] = []
    for root_spec, origins in _REMOTES_POSIX:
        with _scratch() as root:
            _build(root, _POSIX_TREE)
            recs = [_record(_scrubbed(o, root)) for o in origins]
            got = leaves._remote_keys(recs, root_spec.replace("@", root))
            rows.append(
                {
                    "k": "remote_keys",
                    "tree": _POSIX_TREE,
                    "root": root_spec,
                    "origins": [neutral(o) for o in origins],
                    "o": sorted(k.replace(root, "@") for k in got),
                }
            )
    header = {"fixture": "membership_migrate_leaves_posix", "cases": len(rows)}
    return {_LEAVES_POSIX: jsonl([header, *rows])}
