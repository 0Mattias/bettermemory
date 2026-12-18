"""Fixture: the claim anchors over the membership model itself
(``membership_anchoring.jsonl``, not gated).

The native build reads it in
``native/crates/bettermemory-core/src/membership/anchoring.rs``. This
pins `verify_anchoring.Anchoring` over a real `Membership`, as
`handlers._shared.caller_anchoring` builds it from the caller's model and
resolution: every call the anchoring makes reaches the model's own
`homes`, `home`, `checkout`, `checkouts`, `live_view`, `canonical`,
`anchor`, `translate` and `machine`.

One JSON object per line, keys sorted, ASCII. Each line is a case:
``tables`` and ``live`` as ``gen_membership_anchor`` spells them (the
model is machine ``M1``), ``c`` the caller (null or ``[project,
checkout]``), ``hc`` the [root, sha] pairs `holds_commit` answers True
for, ``fail`` (null, or ``[method, n]``: the store raises at its n-th
call of the method) and ``steps``. A step holds ``op`` (an op of
``gen_verify_anchoring_anchor``), ``o`` its answer or the raise as
``gen_membership_core`` spells one, ``log`` the store's calls, ``lv`` the
view paths whose liveness was read and ``pl`` the calls of the path
rules and of `holds_commit`, each in order. A raise ends its case, as it
ends a request.

The path rules and ``expanduser`` are the stand-ins of
``gen_verify_anchoring_anchor``; `os.getcwd` answers ``/cwd``. Nothing
here depends on the Python release, the Unicode data or the platform.
"""

from __future__ import annotations

import os
import os.path
from typing import Any
from unittest import mock

from bettermemory import membership as mm
from bettermemory import verify_anchoring as va

from ._common import jsonl
from .gen_membership_anchor import _Run, _translate_tables
from .gen_membership_core import _raised, _spelled
from .gen_membership_rows import enc
from .gen_verify_anchoring_anchor import Log, _held, _patched, _Paths, _run


def _tables() -> dict[str, Any]:
    t = _translate_tables()
    remotes = {
        "K2": [],
        "K3": ["https://h/o/other", "origin"],
        "KE": ["https://h/o/p4"],
        "K8": ["https://h/o/p4", "origin"],
        "K9": ["https://h/o/p4"],
        "K0": ["https://h/o/p4"],
        "K7": ["https://h/o/p4"],
    }
    for k in t["checkouts"]:
        if k["id"] in remotes:
            k["remotes_json"] = remotes[k["id"]]
    return t


def _case(
    name: str,
    c: list[Any] | None,
    hc: list[list[str]],
    ops: list[list[Any]],
    live: dict[str, str],
    tables: dict[str, Any] | None = None,
    fail: list[Any] | None = None,
) -> dict[str, Any]:
    tables = _tables() if tables is None else tables
    run = _Run(tables, live, fail)
    pl: Log = []
    paths = _Paths(pl)
    caller = None if c is None else mm.Resolution("resolved", c[0], c[1], "stamped")
    steps = []
    anchors: list[Any] = []
    with (
        _patched(paths, _held(hc, pl)),
        mock.patch.object(os.path, "expanduser", paths.expanduser),
        mock.patch.object(os, "getcwd", lambda: "/cwd"),
    ):
        anchoring = va.Anchoring(run.m, caller)
        for op in ops:
            start, at = len(run.stub.log), len(pl)
            run.lv = []
            raised = False
            try:
                o = enc(_run([op], anchoring, anchors, paths)[0])
            except Exception as e:  # noqa: BLE001 - the raise is the record
                o, raised = _raised(e), True
            steps.append(
                {
                    "op": op,
                    "o": o,
                    "log": enc(run.stub.log[start:]),
                    "lv": run.lv,
                    "pl": pl[at:],
                }
            )
            if raised:
                break
    return {
        "case": name,
        "tables": _spelled(tables),
        "live": live,
        "c": c,
        "hc": hc,
        "fail": fail,
        "steps": steps,
    }


_LIVE = {
    p: "live"
    for p in (
        "/w/one",
        "/w/two",
        "/w/three",
        "/w/five",
        "/w/eight",
        "/w/nine",
        "/w/zero",
        "/w/one/vendor/lib",
    )
}

_IDS = ["R1", "R2", "R3", "R4", "R5", "R6", "R8", "R9", "R0"]

_RECORDS: list[list[Any]] = [
    ["prime", ["R1", "R1", "R0", "R3"]],
    ["prime", ["R1", "R2"]],
    ["home", "R1"],
    ["home", "R0"],
    ["home", "R4"],
    ["caller_root"],
    ["caller_root"],
    *[["for_record", r, None] for r in _IDS],
    ["for_record", "R1", "/o"],
    ["for_record", "R1", None],
    ["absolute", 0, "/w/one-old/src/a.py"],
    ["absolute", 0, "/w/one-old/src/a.py"],
    ["absolute", 1, "/far/four/d.py"],
    ["absolute", 0, "~/n"],
    ["absolute", 2, "/elsewhere/x.py"],
    ["absolute", 0, "/tie/app/g.py"],
    ["absolute", 0, "/odd/solo/k.py"],
    ["commit_root", 0, "c1"],
    ["commit_root", 0, "c1"],
    ["commit_root", 6, None],
    ["commit_root", 6, "c2"],
    ["commit_root", 4, None],
    ["convicting", 0],
    ["declared_root", 6],
    ["translate", "/w/one/src/a.py"],
    ["translate", "rel/one/h.py"],
    ["holds", "/w/one", "c1"],
]

_CALLERS: list[list[Any] | None] = [
    None,
    ["P001", "K2"],
    ["P002", "K3"],
    ["P004", "K9"],
    ["P001", None],
    [None, "K2"],
    ["P001", "KX"],
]


def _cases() -> list[dict[str, Any]]:
    held = [["/w/one", "c1"], ["/w/nine", "c2"], ["/w/zero", "c2"]]
    out = [
        _case(f"records_{i}", c, held, _RECORDS, _LIVE) for i, c in enumerate(_CALLERS)
    ]
    # the home checkouts gone: stand-ins, and the legacy stamp's witness
    gone = {p: s for p, s in _LIVE.items() if p not in ("/w/one", "/w/three")}
    out += [
        _case(f"standins_{i}", c, held, _RECORDS, gone)
        for i, c in enumerate(_CALLERS[:4])
    ]
    out.append(_case("nothing_live", ["P001", "K2"], held, _RECORDS, {}))
    # a home in a checkout no row names: the model's KeyError, uncaught
    out.append(
        _case(
            "unknown_home_checkout",
            None,
            [],
            [["home", "R7"], ["for_record", "R7", None], ["home", "R1"]],
            _LIVE,
        )
    )
    out.append(
        _case(
            "unknown_caller_checkout",
            ["P001", "KX"],
            [],
            [["caller_root"], ["for_record", "R3", None], ["home", "R1"]],
            _LIVE,
        )
    )
    out.append(
        _case(
            "no_rows",
            ["P001", "K1"],
            [],
            [
                ["prime", ["R1"]],
                ["for_record", "R1", None],
                ["caller_root"],
                ["translate", "/w/one/a.py"],
            ],
            {},
            {"projects": []},
        )
    )
    # the stand-in is a merged project's checkout, then another
    # machine's checkout with a view recorded here
    out.append(
        _case(
            "standin_merged",
            None,
            [],
            [["for_record", "R1", None]],
            {"/w/three": "live"},
        )
    )
    out.append(
        _case(
            "standin_other_machine",
            None,
            [],
            [["for_record", "R8", None]],
            {"/odd/solo": "live"},
        )
    )
    # the store fails at each of its calls in turn: the raise is the
    # request's, and nothing is asked after it
    failing: list[list[Any]] = [
        ["caller_root"],
        ["for_record", "R1", None],
        ["absolute", 0, "/w/one-old/src/a.py"],
    ]
    for at in [["rows", n] for n in range(1, 13)] + [["scopes", 1]]:
        out.append(
            _case(
                f"store_fails_{at[0]}_{at[1]}",
                ["P001", "K2"],
                [],
                failing,
                _LIVE,
                fail=at,
            )
        )
    return out


def generate() -> dict[str, bytes]:
    return {"membership_anchoring.jsonl": jsonl(_cases())}
