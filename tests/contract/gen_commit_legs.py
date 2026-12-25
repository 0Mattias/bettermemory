"""Fixtures: one call's commit legs (``commit_legs.jsonl``, not gated;
``commit_legs_posix.jsonl``, POSIX only).

The native build reads them in
``native/crates/bettermemory-core/src/commit_legs.rs``. This pins
`commit_legs`: the whys and their recommendation texts,
`unchecked_recommendation`, `unchecked_verdict`, `names_a_repository`,
`counted_at_caller`, `_AtHome`, and `CommitLegs` (its constructor,
`active`, `prime`, `lookup`, `read_root` and `store`).

One JSON object per line, keys sorted, ASCII. The first line is the
header ``{"k": "header", "count": n}``; every other line is a case, ``f``
naming it.

``commit_legs.jsonl`` holds no path:

- ``"const"``: the whys, `UNMAPPED_ANCHOR`, the recommendations in the
  dict's order and `UNCHECKED_RECOMMENDATIONS` sorted;
- ``"nar"``: `names_a_repository(*a)`, ``o`` a bool;
- ``"cac"``: `counted_at_caller(id, repo, caller_origin=, admission=)`,
  the caller ``null`` or ``{"cwd", "repo"}``, the admission counting every
  id but those in ``deny``; ``o`` the answer, ``log`` the ids it asked;
- ``"rec"``: `unchecked_recommendation(CommitLegUnchecked(why, rule))`,
  ``o`` the text or ``{"raise": class name}``;
- ``"uv"``: `unchecked_verdict(v)`;
- ``"at_home"``: `_AT_HOME.prime(ids)` and `drift_counts` of each id.

``commit_legs_posix.jsonl`` holds the ``"legs"`` cases, POSIX only since
a pass is opened at ``str(Path(cwd))``, the host flavour's spelling, and
the anchors are compared through the host's `Path`. A case builds one
`CommitLegs` from ``caller`` (null, or ``{"cwd", "repo"}``), ``adm`` (null,
or the ids its admission does not count), ``anc`` (null, or a table from
record id to the anchor `for_record` answers: null for no home row, or
``{"root", "rule", "cr" (caller_root), "rr" (recorded_roots), "sb"
(commit_standin), "held" ([root, sha] pairs the store holds)}``) and
``eager``, with `commit_legs._DriftPass` replaced by a scripted pass:
``passes`` maps a pass's ``str(cwd)`` to ``ts`` (what `timestamps`
answers: null, ``"unread"`` or ``"dates"``), ``ha`` (`history_applies`),
``look`` (record id to what `lookup` answers: ``"u"`` unanswered, ``"n"``
None, ``{"drift": n}``, ``{"unread": value}``; any other id ``"n"``) and
``raise`` (``open``, ``lookup``, ``timestamps``, ``history_applies`` or
``store`` to the exceptions its next calls raise, in order, each after
the call is logged; ``open`` raises out of the pass's constructor).
The records are ``recs``; ``steps`` runs ``["lookup", id, resolve,
stamped]``, ``["read_root", id]``, ``["store"]``, ``["active"]`` and
``["prime", ids]`` in order. ``o`` is each step's answer (a leg is null,
``{"drift": n}``, ``{"unread": value}`` or ``{"unchecked": [why, rule]}``;
a raise ``{"raise": class name}``), or ``{"raise": class name}`` alone
where `CommitLegs` itself raises and no step runs, and ``log`` every call
the scripted pass, admission and anchoring saw, with the budget's root
(``[root, home]`` or null) and whether a budget was active where the pass
reads.

`git_read_budget` runs with no call scope and no deadline; a scripted
``ReadDeadline`` stands for the deadline. ``$HOME`` is ``/hd/u``. Paths
are under ``/w/``.
"""

from __future__ import annotations

import datetime as dt
import itertools
import os
from pathlib import Path
from types import SimpleNamespace
from collections.abc import Callable
from typing import Any
from unittest import mock

from bettermemory import commit_legs as cl
from bettermemory import git_read_budget
from bettermemory import verify_anchoring as va
from bettermemory.commit_anchors import UNMAPPED_ANCHOR
from bettermemory.git_read_budget import ReadDeadline
from bettermemory.origin_history import HistoryUnread
from bettermemory.verify import ResolvedCommitDrift

from ._common import jsonl

HOME = "/hd/u"
SINCE = dt.datetime(2026, 1, 2, 3, 4, 5, tzinfo=dt.timezone.utc)
HEAD = "a" * 40
OTHER_HEAD = "b" * 40

_RAISES: dict[str, type[Exception]] = {
    "ReadDeadline": ReadDeadline,
    "RuntimeError": RuntimeError,
}


# --- commit_legs.jsonl -----------------------------------------------------


class _Counting:
    """An admission that counts every id but `deny`'s, logging each ask."""

    def __init__(self, deny: list[str], log: list[Any]) -> None:
        self.deny = deny
        self.log = log

    def prime(self, ids: Any) -> None:
        self.log.append(["adm_prime", list(ids)])

    def drift_counts(self, record_id: str) -> bool:
        self.log.append(["admit", record_id])
        return record_id not in self.deny


def _plain_rows() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = [
        {
            "f": "const",
            "o": {
                "UNCONFIRMED": cl.UNCONFIRMED,
                "NO_HISTORY": cl.NO_HISTORY,
                "NO_HOME": cl.NO_HOME,
                "UNMAPPED_ANCHOR": UNMAPPED_ANCHOR,
                "recommendations": [
                    [why, text] for why, text in cl._UNCHECKED_RECOMMENDATIONS.items()
                ],
                "all": sorted(cl.UNCHECKED_RECOMMENDATIONS),
            },
        }
    ]
    values = [None, "", "x"]
    for a in itertools.product(values, repeat=3):
        rows.append({"f": "nar", "a": list(a), "o": cl.names_a_repository(*a)})
    for odd in ([" ", None, None], [None, "\x00", None], [None, None, "0"]):
        rows.append({"f": "nar", "a": odd, "o": cl.names_a_repository(*odd)})
    callers: list[dict[str, Any] | None] = [None]
    callers += [
        {"cwd": cwd, "repo": repo}
        for cwd, repo in itertools.product([None, "", "/w/c"], [None, "", "u"])
    ]
    for caller, repo, deny in itertools.product(callers, [None, "", "u"], [[], ["m1"]]):
        log: list[Any] = []
        # `counted_at_caller` reads only the origin's `cwd` and `repo`.
        origin: Any = None if caller is None else SimpleNamespace(**caller)
        answer = cl.counted_at_caller(
            "m1", repo, caller_origin=origin, admission=_Counting(deny, log)
        )
        rows.append(
            {
                "f": "cac",
                "caller": caller,
                "repo": repo,
                "deny": deny,
                "o": answer,
                "log": log,
            }
        )
    whys = [cl.UNCONFIRMED, cl.NO_HISTORY, cl.NO_HOME, UNMAPPED_ANCHOR]
    for why, rule in itertools.product([*whys, "other", ""], ["", "project_checkout"]):
        try:
            o: Any = cl.unchecked_recommendation(cl.CommitLegUnchecked(why, rule))
        except Exception as exc:  # noqa: BLE001 - the class is the answer
            o = {"raise": type(exc).__name__}
        rows.append({"f": "rec", "why": why, "rule": rule, "o": o})
    for v in [
        "fresh",
        "spot_check_recommended",
        "spot_check_required",
        "stale",
        "",
        "Fresh",
        "fresh ",
    ]:
        rows.append({"f": "uv", "v": v, "o": cl.unchecked_verdict(v)})
    ids = ["", "m1", "m1"]
    # What `prime` returns is pinned: it reads nothing and answers None.
    prime: Callable[[list[str]], object] = cl._AT_HOME.prime
    rows.append(
        {
            "f": "at_home",
            "ids": ids,
            "prime": prime(ids),
            "counts": [cl._AT_HOME.drift_counts(i) for i in ids],
        }
    )
    return rows


# --- commit_legs_posix.jsonl -----------------------------------------------


def _budget() -> list[Any]:
    root = git_read_budget._ROOT.get()
    return [
        None if root is None else [root[0], root[1]],
        git_read_budget._ACTIVE.get() is not None,
    ]


def _leg(leg: Any) -> Any:
    if leg is None:
        return None
    if isinstance(leg, ResolvedCommitDrift):
        return {"drift": leg.count}
    if isinstance(leg, HistoryUnread):
        return {"unread": leg.value}
    if isinstance(leg, cl.CommitLegUnchecked):
        return {"unchecked": [leg.why, leg.rule]}
    raise TypeError(leg)


class _World:
    """The scripted side of one case: the passes' tables and the log."""

    def __init__(self, case: dict[str, Any]) -> None:
        self.case = case
        self.log: list[Any] = []
        self.raises: dict[str, dict[str, list[str]]] = {
            cwd: {name: list(names) for name, names in p.get("raise", {}).items()}
            for cwd, p in case["passes"].items()
        }

    def table(self, cwd: str) -> dict[str, Any]:
        found: dict[str, Any] = self.case["passes"].get(cwd, {})
        return found

    def raise_next(self, cwd: str, name: str) -> None:
        pending = self.raises.get(cwd, {}).get(name, [])
        if pending:
            raise _RAISES[pending.pop(0)]


def _pass_class(world: _World, admission: Any) -> type:
    class _ScriptedPass:
        def __init__(
            self, cwd: Path, caller_repo: str, scope: Any, *, at_home: bool = False
        ) -> None:
            self.cwd = cwd
            self.at_home = at_home
            if scope is cl._AT_HOME:
                kind = "home"
            elif scope is admission:
                kind = "caller"
            else:
                kind = "other"
            world.log.append(["open", str(cwd), caller_repo, kind, at_home])
            world.raise_next(str(cwd), "open")

        def lookup(
            self,
            record: Any,
            last_verified_at: Any,
            *,
            resolve: bool = True,
            anchor_paths: tuple[str, ...] | None = None,
        ) -> tuple[bool, Any]:
            cwd = str(self.cwd)
            assert anchor_paths is not None
            world.log.append(
                ["lookup", cwd, record.id, resolve, list(anchor_paths), *_budget()]
            )
            world.raise_next(cwd, "lookup")
            answer = world.table(cwd).get("look", {}).get(record.id, "n")
            if answer == "u":
                return False, None
            if answer == "n":
                return True, None
            if "drift" in answer:
                return True, ResolvedCommitDrift(answer["drift"])
            return True, HistoryUnread(answer["unread"])

        def timestamps(self) -> Any:
            cwd = str(self.cwd)
            world.log.append(["timestamps", cwd, *_budget()])
            world.raise_next(cwd, "timestamps")
            ts = world.table(cwd).get("ts")
            if ts is None:
                return None
            if ts == "unread":
                return HistoryUnread.TIMEOUT
            return [SINCE]

        def history_applies(self) -> bool:
            cwd = str(self.cwd)
            world.log.append(["applies", cwd, *_budget()])
            world.raise_next(cwd, "history_applies")
            return bool(world.table(cwd).get("ha", True))

        def store(self) -> bool:
            cwd = str(self.cwd)
            world.log.append(["store", cwd])
            world.raise_next(cwd, "store")
            return True

    return _ScriptedPass


class _ScriptedAnchoring:
    """`Anchoring`'s `prime` and `for_record`, answering real `ClaimAnchor`
    values whose store reads (`holds`) are scripted."""

    def __init__(self, table: dict[str, Any], log: list[Any]) -> None:
        self.table = table
        self.log = log

    def prime(self, ids: Any) -> None:
        self.log.append(["anc_prime", list(ids)])

    def for_record(
        self,
        record_id: str,
        *,
        origin_root: str | None = None,
        origin_cwd: str | None = None,
    ) -> va.ClaimAnchor | None:
        self.log.append(["for_record", record_id, origin_root])
        a = self.table.get(record_id)
        if a is None:
            return None
        held = {tuple(p) for p in a.get("held", [])}
        log = self.log

        def holds(root: str, sha: str) -> bool:
            log.append(["holds", root, sha])
            return (root, sha) in held

        return va.ClaimAnchor(
            root=a.get("root"),
            rule=a["rule"],
            caller_root=a.get("cr"),
            holds=holds,
            origin_root=origin_root,
            recorded_roots=tuple(a.get("rr", ())),
            commit_standin=a.get("sb", False),
        )


def _record(rid: str, r: dict[str, Any]) -> Any:
    origin = r.get("origin")
    return SimpleNamespace(
        id=rid,
        body=r.get("body", ""),
        claims=r.get("claims", []),
        origin=None
        if origin is None
        else SimpleNamespace(
            repo=origin.get("repo"), worktree_root=origin.get("wr"), cwd=None
        ),
        verified_head=r.get("vh"),
        verified_paths=r.get("vp", []),
        verified_absent_paths=[],
        verified_path_targets=None,
        verified_absent_path_targets=None,
    )


def _step(legs: Any, recs: dict[str, Any], step: list[Any]) -> Any:
    kind = step[0]
    try:
        if kind == "lookup":
            _rid, resolve, stamped = step[1], step[2], step[3]
            answered, leg = legs.lookup(
                recs[step[1]], SINCE if stamped else None, resolve=resolve
            )
            return [answered, _leg(leg)]
        if kind == "read_root":
            return legs.read_root(recs[step[1]])
        if kind == "store":
            return legs.store()
        if kind == "active":
            return legs.active
        if kind == "prime":
            return legs.prime(iter(step[1]))
    except Exception as exc:  # noqa: BLE001 - the class is the answer
        return {"raise": type(exc).__name__}
    raise ValueError(kind)


def _legs_case(case: dict[str, Any]) -> dict[str, Any]:
    world = _World(case)
    admission = None if case["adm"] is None else _Counting(case["adm"], world.log)
    # The legs read the anchoring's `prime` and `for_record`, and the
    # origin's `cwd` and `repo`.
    anchoring: Any = (
        None if case["anc"] is None else _ScriptedAnchoring(case["anc"], world.log)
    )
    caller = case["caller"]
    origin: Any = None if caller is None else SimpleNamespace(**caller)
    recs = {rid: _record(rid, r) for rid, r in case["recs"].items()}
    env = dict(os.environ)
    env["HOME"] = HOME
    with (
        mock.patch.dict(os.environ, env, clear=True),
        mock.patch.object(cl, "_DriftPass", _pass_class(world, admission)),
    ):
        try:
            legs = cl.CommitLegs(origin, admission, anchoring, eager=case["eager"])
        except Exception as exc:  # noqa: BLE001 - the class is the answer
            out: Any = {"raise": type(exc).__name__}
        else:
            out = [_step(legs, recs, step) for step in case["steps"]]
    return {**case, "f": "legs", "o": out, "log": world.log}


def _case(
    n: str,
    recs: dict[str, Any],
    steps: list[list[Any]],
    *,
    caller: dict[str, Any] | None = None,
    adm: list[str] | None = None,
    anc: dict[str, Any] | None = None,
    passes: dict[str, Any] | None = None,
    eager: bool = False,
    plain: bool = False,
    no_adm: bool = False,
) -> dict[str, Any]:
    """A case; the caller and admission default to ``/w/a``, repo ``u``,
    counting every id, unless `plain` asks for neither or `no_adm` for no
    admission."""
    if caller is None and not plain:
        caller = {"cwd": "/w/a", "repo": "u"}
    if adm is None and not plain and not no_adm:
        adm = []
    return {
        "n": n,
        "caller": caller,
        "adm": adm,
        "anc": anc,
        "passes": passes or {},
        "eager": eager,
        "recs": recs,
        "steps": steps,
    }


def _look(rid: str, resolve: bool = True, stamped: bool = True) -> list[Any]:
    return ["lookup", rid, resolve, stamped]


HOMED = {"repo": "u", "wr": "/w/h"}

# The records the cases share.
R: dict[str, dict[str, Any]] = {
    "plain": {"body": "see src/a.py", "origin": HOMED},
    "noanchor": {"body": "plain words", "origin": HOMED},
    "emptyclaims": {"claims": ["", "  "], "origin": HOMED},
    "claimonly": {"claims": ["symbol:src/a.py::f"], "origin": HOMED},
    "norepo": {"body": "see src/a.py"},
    "emptyrepo": {"body": "see src/a.py", "origin": {"repo": "", "wr": ""}, "vh": ""},
    "headonly": {"body": "see src/a.py", "vh": HEAD},
    "rootonly": {"body": "see src/a.py", "origin": {"repo": None, "wr": "/w/h"}},
    "relsuffix": {"vp": ["../x.py"], "origin": HOMED},
    "attested": {
        "vp": ["src/b.py", "src/b.py"],
        "body": "see src/a.py",
        "origin": HOMED,
    },
    "unmapped": {"vp": ["/w/o/src/a.py"], "origin": {"repo": "u", "wr": "/w/o"}},
    "stamped": {"body": "see src/a.py", "origin": HOMED, "vh": HEAD},
}


def _recs(*names: str) -> dict[str, Any]:
    return {n: R[n] for n in names}


def _home(rid: str, root: str = "/w/h", rule: str = "home_checkout") -> dict[str, Any]:
    return {rid: {"root": root, "rule": rule}}


def _cases() -> list[dict[str, Any]]:
    gates = [
        "noanchor",
        "emptyclaims",
        "relsuffix",
        "norepo",
        "emptyrepo",
        "plain",
        "claimonly",
        "attested",
    ]
    out = [
        _case(
            "gates in order, a caller and no anchoring",
            _recs(*gates),
            [_look("plain", stamped=False), *[_look(g) for g in gates], ["active"]],
            passes={
                "/w/a": {
                    "look": {"plain": {"drift": 3}, "claimonly": {"unread": "timeout"}}
                }
            },
        ),
        _case(
            "gates with an anchoring: exempt rows ask no anchor",
            _recs("noanchor", "norepo", "unmapped", "plain"),
            [_look("noanchor"), _look("norepo"), _look("unmapped"), _look("plain")],
            anc={
                "unmapped": {"root": "/w/live", "rule": "project_checkout"},
                "plain": {"root": "/w/h", "rule": "home_checkout"},
            },
            passes={
                "/w/a": {"look": {"unmapped": {"drift": 9}, "plain": {"drift": 1}}}
            },
        ),
        _case(
            "unmapped without an anchoring is read at the caller",
            _recs("unmapped"),
            [_look("unmapped")],
            passes={"/w/a": {"look": {"unmapped": {"drift": 2}}}},
        ),
        _case(
            "the caller answers: unanswered, a leg, None unresolved",
            _recs("plain", "claimonly", "attested"),
            [
                _look("plain"),
                _look("claimonly"),
                _look("attested", resolve=False),
                ["active"],
            ],
            passes={
                "/w/a": {
                    "look": {
                        "plain": "u",
                        "claimonly": {"unread": "shallow"},
                        "attested": "n",
                    }
                }
            },
        ),
        _case(
            "None at the caller, its history applies, read once",
            _recs("plain", "claimonly"),
            [_look("plain"), _look("claimonly"), _look("plain"), ["active"]],
            passes={"/w/a": {"ha": True}},
        ),
        _case(
            "None at the caller, no history there, no anchoring",
            _recs("plain", "claimonly"),
            [_look("plain"), ["active"], _look("claimonly"), ["read_root", "plain"]],
            passes={"/w/a": {"ha": False}},
        ),
        _case(
            "None at the caller, no history there, read at the home",
            _recs("plain", "claimonly"),
            [_look("plain"), _look("claimonly"), ["active"], ["store"]],
            anc={
                "plain": {"root": "/w/h", "rule": "home_checkout"},
                "claimonly": {"root": "/w/h", "rule": "home_checkout"},
            },
            passes={
                "/w/a": {"ha": False},
                "/w/h": {"look": {"claimonly": {"drift": 4}}},
            },
        ),
        _case(
            "not counted at the caller: denied, no repo, read at the home",
            _recs("plain", "rootonly", "headonly"),
            [_look("plain"), _look("rootonly"), _look("headonly")],
            adm=["plain"],
            anc={
                "plain": {"root": "/w/h", "rule": "home_checkout"},
                "rootonly": {"root": "/w/h", "rule": "home_checkout"},
                "headonly": {"root": "/w/h2", "rule": "home_checkout"},
            },
        ),
        _case(
            "no home, global, unconfirmed with its rule",
            _recs("plain", "noanchor", "stamped", "rootonly", "headonly"),
            [
                _look("plain"),
                _look("noanchor"),
                _look("stamped"),
                _look("rootonly"),
                _look("headonly"),
            ],
            plain=True,
            anc={
                "plain": None,
                "noanchor": None,
                "stamped": {"root": None, "rule": "global_record"},
                "rootonly": {"root": None, "rule": "no_live_checkout"},
                "headonly": {"root": "/w/p", "rule": "project_checkout", "cr": "/w/c"},
            },
        ),
        _case(
            "commit_root: the caller's checkout, a stand-in, an author-date stand-in",
            _recs("stamped", "headonly", "rootonly"),
            [_look("stamped"), _look("headonly"), _look("rootonly")],
            plain=True,
            anc={
                "stamped": {
                    "root": "/w/p",
                    "rule": "project_checkout",
                    "cr": "/w/c",
                    "held": [["/w/c", HEAD]],
                },
                "headonly": {
                    "root": "/w/p",
                    "rule": "project_checkout",
                    "cr": "/w/c",
                    "held": [["/w/p", HEAD]],
                },
                "rootonly": {"root": "/w/s", "rule": "project_checkout", "sb": True},
            },
        ),
        _case(
            "two records at one root: one pass, its history read once",
            _recs("plain", "claimonly", "attested"),
            [_look("plain"), _look("claimonly"), _look("attested"), ["store"]],
            plain=True,
            anc={
                "plain": {"root": "/w/h", "rule": "home_checkout"},
                "claimonly": {"root": "/w/h", "rule": "home_checkout"},
                "attested": {"root": "/w/h", "rule": "home_checkout"},
            },
            passes={"/w/h": {"look": {"attested": {"drift": 5}}}},
        ),
        _case(
            "three roots: store in the order opened",
            _recs("plain", "claimonly", "attested"),
            [_look("plain"), _look("claimonly"), _look("attested"), ["store"]],
            anc={
                "plain": {"root": "/w/r3", "rule": "home_checkout"},
                "claimonly": {"root": "/w/r1", "rule": "home_checkout"},
                "attested": {"root": "/w/r2", "rule": "home_checkout"},
            },
            adm=["plain", "claimonly", "attested"],
        ),
        _case(
            "no history at a root, asked once",
            _recs("plain", "claimonly", "attested"),
            [
                _look("plain"),
                _look("claimonly"),
                _look("attested", resolve=False),
                _look("attested"),
            ],
            plain=True,
            anc={
                "plain": {"root": "/w/h", "rule": "home_checkout"},
                "claimonly": {"root": "/w/h", "rule": "home_checkout"},
                "attested": {"root": "/w/h", "rule": "home_checkout"},
            },
            passes={"/w/h": {"ha": False, "look": {"attested": "n"}}},
        ),
        _case(
            "a root's answers stand: unanswered, a leg, unresolved",
            _recs("plain", "claimonly", "attested"),
            [_look("plain"), _look("claimonly"), _look("attested", resolve=False)],
            plain=True,
            anc={
                "plain": {"root": "/w/h", "rule": "home_checkout"},
                "claimonly": {"root": "/w/h", "rule": "home_checkout"},
                "attested": {"root": "/w/h", "rule": "home_checkout"},
            },
            passes={
                "/w/h": {
                    "ha": False,
                    "look": {"plain": "u", "claimonly": {"unread": "error"}},
                }
            },
        ),
        _case(
            "read_root on each branch, the caller's cwd respelled",
            _recs("plain", "noanchor", "rootonly", "headonly", "stamped"),
            [
                ["read_root", "plain"],
                ["read_root", "noanchor"],
                ["read_root", "rootonly"],
                ["read_root", "headonly"],
                ["read_root", "stamped"],
                _look("plain"),
            ],
            caller={"cwd": "/w//a/", "repo": "u"},
            anc={
                "plain": {"root": "/w/h", "rule": "home_checkout"},
                "noanchor": {"root": "/w/h", "rule": "home_checkout"},
                "rootonly": {"root": "/w/r//", "rule": "home_checkout"},
                "headonly": None,
                "stamped": {"root": None, "rule": "global_record"},
            },
        ),
        _case(
            "read_root with no anchoring, the cwd as Path spells it",
            _recs("plain", "rootonly"),
            [["read_root", "plain"], ["read_root", "rootonly"]],
            caller={"cwd": "/w/./a", "repo": "u"},
        ),
        _case(
            "roots spelled alike by Path open two passes",
            _recs("plain", "claimonly", "attested"),
            [_look("plain"), _look("claimonly"), _look("attested"), ["store"]],
            plain=True,
            anc={
                "plain": {"root": "/w/r//", "rule": "home_checkout"},
                "claimonly": {"root": "/w/r/", "rule": "home_checkout"},
                "attested": {"root": "/w/r", "rule": "home_checkout"},
            },
            passes={"/w/r": {"ha": False}},
        ),
        _case(
            "a caller with an empty cwd: a pass no row counts at",
            _recs("plain"),
            [["active"], _look("plain"), ["read_root", "plain"], ["store"]],
            caller={"cwd": "", "repo": "u"},
        ),
        _case(
            "a caller with an empty repo",
            _recs("plain"),
            [["active"], _look("plain"), ["store"]],
            caller={"cwd": "/w/a", "repo": ""},
        ),
        _case(
            "a caller with no cwd: no pass",
            _recs("plain"),
            [["active"], _look("plain"), ["store"]],
            caller={"cwd": None, "repo": "u"},
        ),
        _case(
            "a caller with no repo: no pass",
            _recs("plain"),
            [["active"], _look("plain"), ["read_root", "plain"]],
            caller={"cwd": "/w/a", "repo": None},
        ),
        _case(
            "no admission: no caller pass, read at the home",
            _recs("plain"),
            [["active"], _look("plain"), ["read_root", "plain"], ["prime", ["plain"]]],
            caller={"cwd": "/w/a", "repo": "u"},
            anc=_home("plain"),
            no_adm=True,
        ),
        _case(
            "no caller, no anchoring: nothing is active",
            _recs("plain"),
            [["active"], _look("plain"), ["read_root", "plain"], ["store"]],
            plain=True,
        ),
        _case(
            "eager with no history: not active, no caller branch",
            _recs("plain"),
            [["active"], _look("plain"), ["read_root", "plain"]],
            eager=True,
            passes={"/w/a": {"ts": None, "look": {"plain": {"drift": 7}}}},
        ),
        _case(
            "eager with no history, an anchoring: read at the home",
            _recs("plain"),
            [["active"], _look("plain"), ["store"]],
            eager=True,
            anc=_home("plain"),
            passes={"/w/a": {"ts": None}},
        ),
        _case(
            "eager with a history: None at the caller stands unasked",
            _recs("plain", "claimonly"),
            [["active"], _look("plain"), _look("claimonly")],
            eager=True,
            anc=_home("plain"),
            passes={"/w/a": {"ts": "dates", "ha": False}},
        ),
        _case(
            "eager with an unread history",
            _recs("plain"),
            [["active"], _look("plain")],
            eager=True,
            passes={"/w/a": {"ts": "unread", "ha": False}},
        ),
        _case(
            "prime: the admission, then the anchoring, the ids as given",
            _recs("plain"),
            [["prime", ["plain", "m2", "plain"]], ["prime", []]],
            anc=_home("plain"),
        ),
        _case(
            "a deadline in the caller's lookup is the hit's fallback",
            _recs("plain", "claimonly"),
            [_look("plain"), _look("claimonly")],
            anc=_home("plain"),
            passes={"/w/a": {"raise": {"lookup": ["ReadDeadline"]}}},
        ),
        _case(
            "a deadline in the caller's history leaves it unread",
            _recs("plain", "claimonly"),
            [_look("plain"), _look("claimonly"), ["active"]],
            passes={
                "/w/a": {"ha": False, "raise": {"history_applies": ["ReadDeadline"]}}
            },
        ),
        _case(
            "a deadline in a root's history leaves it unread",
            _recs("plain", "claimonly"),
            [_look("plain"), _look("claimonly")],
            plain=True,
            anc={
                "plain": {"root": "/w/h", "rule": "home_checkout"},
                "claimonly": {"root": "/w/h", "rule": "home_checkout"},
            },
            passes={
                "/w/h": {"ha": False, "raise": {"history_applies": ["ReadDeadline"]}}
            },
        ),
        _case(
            "a pass's error reaches the caller",
            _recs("plain", "claimonly"),
            [_look("plain"), _look("claimonly"), ["store"]],
            passes={
                "/w/a": {
                    "raise": {"lookup": ["RuntimeError"]},
                    "look": {"claimonly": {"drift": 1}},
                }
            },
        ),
        _case(
            "a root pass's error reaches the caller",
            _recs("plain", "claimonly"),
            [_look("plain"), _look("claimonly")],
            plain=True,
            anc={
                "plain": {"root": "/w/h", "rule": "home_checkout"},
                "claimonly": {"root": "/w/h", "rule": "home_checkout"},
            },
            passes={"/w/h": {"raise": {"history_applies": ["RuntimeError"]}}},
        ),
        _case(
            "anchors projected through the views reach both passes",
            {
                "abs": {"body": "see /w/h/src/a.py and src/a.py", "origin": HOMED},
                "viewed": {"vp": ["/w/old/src/e.py"], "origin": HOMED},
            },
            [_look("abs"), _look("viewed"), _look("abs")],
            anc={
                rid: {"root": "/w/h", "rule": "home_checkout", "rr": ["/w/old"]}
                for rid in ("abs", "viewed")
            },
            passes={"/w/a": {"ha": False, "look": {"abs": {"drift": 1}}}},
        ),
        # `$HOME` is the generator's `/hd/u`, so a `~` path is read through
        # the home the legs hand the anchors and the projection.
        _case(
            "a ~ attestation dedupes against its expanded spelling",
            {"t": {"vp": ["~/src/a.py", f"{HOME}/src/a.py"], "origin": HOMED}},
            [_look("t")],
        ),
        _case(
            "a ~ attestation projected through a recorded root",
            {
                "t": {
                    "vp": ["~/proj/src/a.py"],
                    "origin": {"repo": "u", "wr": f"{HOME}/proj"},
                }
            },
            [_look("t")],
            plain=True,
            anc={
                "t": {
                    "root": f"{HOME}/proj",
                    "rule": "home_checkout",
                    "rr": [f"{HOME}/proj"],
                }
            },
        ),
        _case(
            "the caller's pass raises as it opens: out of the constructor",
            _recs("plain"),
            [["active"], _look("plain")],
            passes={"/w/a": {"raise": {"open": ["RuntimeError"]}}},
        ),
        _case(
            "a deadline opening the caller's pass escapes the constructor",
            _recs("plain"),
            [["active"]],
            passes={"/w/a": {"raise": {"open": ["ReadDeadline"]}}},
        ),
        _case(
            "eager's timestamps raises out of the constructor",
            _recs("plain"),
            [["active"]],
            eager=True,
            passes={"/w/a": {"ts": "dates", "raise": {"timestamps": ["RuntimeError"]}}},
        ),
        _case(
            "a deadline in eager's timestamps escapes the constructor",
            _recs("plain"),
            [["active"]],
            eager=True,
            passes={"/w/a": {"ts": "dates", "raise": {"timestamps": ["ReadDeadline"]}}},
        ),
        _case(
            "a root pass that fails to open opens again on the next row",
            _recs("plain", "claimonly", "attested"),
            [
                _look("plain"),
                _look("claimonly"),
                _look("attested"),
                _look("plain"),
                ["store"],
            ],
            plain=True,
            anc={
                rid: {"root": "/w/h", "rule": "home_checkout"}
                for rid in ("plain", "claimonly", "attested")
            },
            passes={"/w/h": {"raise": {"open": ["ReadDeadline", "RuntimeError"]}}},
        ),
        _case(
            "a root pass's lookup raises; a deadline there is the hit's fallback",
            _recs("plain", "claimonly", "attested"),
            [_look("plain"), _look("claimonly"), _look("attested"), ["store"]],
            plain=True,
            anc={
                rid: {"root": "/w/h", "rule": "home_checkout"}
                for rid in ("plain", "claimonly", "attested")
            },
            passes={"/w/h": {"raise": {"lookup": ["RuntimeError", "ReadDeadline"]}}},
        ),
        _case(
            "store's error at the caller stops it before the roots",
            _recs("plain", "claimonly"),
            [_look("plain"), _look("claimonly"), ["store"], ["store"]],
            adm=["plain", "claimonly"],
            anc={
                "plain": {"root": "/w/r1", "rule": "home_checkout"},
                "claimonly": {"root": "/w/r2", "rule": "home_checkout"},
            },
            passes={"/w/a": {"raise": {"store": ["ReadDeadline"]}}},
        ),
        _case(
            "store's error at a root leaves the later roots unstored",
            _recs("plain", "claimonly", "attested"),
            [
                _look("plain"),
                _look("claimonly"),
                _look("attested"),
                ["store"],
                ["store"],
            ],
            adm=["plain", "claimonly", "attested"],
            anc={
                "plain": {"root": "/w/r1", "rule": "home_checkout"},
                "claimonly": {"root": "/w/r2", "rule": "home_checkout"},
                "attested": {"root": "/w/r3", "rule": "home_checkout"},
            },
            passes={"/w/r2": {"raise": {"store": ["RuntimeError"]}}},
        ),
    ]
    return out


def generate() -> dict[str, bytes]:
    rows = _plain_rows()
    return {"commit_legs.jsonl": jsonl([{"k": "header", "count": len(rows)}, *rows])}


def generate_posix() -> dict[str, bytes]:
    rows = [_legs_case(c) for c in _cases()]
    return {
        "commit_legs_posix.jsonl": jsonl([{"k": "header", "count": len(rows)}, *rows])
    }
