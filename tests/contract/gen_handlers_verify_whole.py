"""Fixture: `handlers.verify.memory_verify` whole
(``handlers_verify_whole.jsonl``).

The native build runs it in
``native/crates/bettermemory-core/src/handlers/verify/steps.rs`` (`Bound`
under `handler::memory_verify`). Each case is a store as
``store_batch.jsonl``'s are (``gen_store_records_b.run_case``: every clock
and mint fixed and recorded in the order read; after each step the rows
appended, the state's digest, the index), its steps the writers of
``gen_store_batch`` and ``memory_verify`` steps.

A ``memory_verify`` step is the reference's own handler for ``id`` with
``args`` (the tool's arguments given, of any JSON type, as a call that
skipped the tool's validation gives them; the rest keep their defaults),
over the case's store and a recorder that keeps what it is told. The disk is
the scratch tree of the header's ``tree`` (``[kind, path, text]`` rows as
``anchor_host_posix.jsonl`` spells them), the working directory its root
and ``HOME`` its ``home``. Four names of the handler's module are
replaced, each by what the step says:

- `_advance_turn`: counted (``turns`` in the outcome);
- `request_cwd`: ``cwd``;
- `caller_anchoring`: the steps of ``between`` are run (another writer
  landing after the snapshot was read), then it answers the reference's
  `Anchoring` over the stub membership model of
  ``gen_verify_anchoring_anchor`` for the world ``world`` with the
  caller's resolution, and the reference's `Caller` of ``caller`` as
  ``gen_store_batch`` makes it (its model the store's own);
- `head_sha`: ``heads``, a table root -> sha.

`verify_anchoring.holds_commit` raises: nothing here reads a commit.

In a step and in the header ``@`` stands for the tree's resolved root;
the outcome spells the root ``@`` too. Nothing the store holds names the
root: a record read at the live tree records the relative root ``w``, or
has a home row and is read where the world's anchor says. The generator
refuses a run whose rows or returned state would hold the root.

A step returns ``{"result": the response's or the stale payload's
canonical text, "events": the text of the [kind, event] pairs recorded,
"turns": n}``; a raise is the step's refusal, as ``store_batch.jsonl``
records one.

The header's ``nb`` and ``ns`` hold, for each Python file of the tree,
what `claims.check_claim` and `symbols.check_symbol_citations` read of
its `ast.parse`, by the text's digest (``gen_claims_oracle._bindings``,
``gen_symbols._names``).

Gates: the same as ``store_batch.jsonl``'s, and POSIX only.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import os
import tempfile
from pathlib import Path
from types import SimpleNamespace
from typing import Any, cast
from unittest import mock

from bettermemory import verify_anchoring as va
from bettermemory.handlers import verify as hv
from bettermemory.location import Caller
from bettermemory.membership_records import Resolution

from ._sandbox import world
from .gen_claims_oracle import _bindings
from .gen_log import STORE_ID
from .gen_store_batch import (
    HEAD,
    _lines,
    _one,
    _payload,
    _Recorder,
    _StampModel,
    caller,
    home_row,
    verify,
)
from .gen_store_open import ENGINE, PRAGMAS
from .gen_store_records_b import put, run_case
from .gen_store_write import _refusal, ulid
from .gen_symbols import _names
from .gen_verify_anchoring_anchor import _Model

OK_PY = "X = 1\n\n\ndef run():\n    return X\n"

TREE: tuple[tuple[str, str, str], ...] = (
    ("d", "home", ""),
    ("d", "w", ""),
    ("d", "w/src", ""),
    ("d", "w/docs", ""),
    ("f", "w/src/ok.py", OK_PY),
    ("f", "w/src/other.py", "Y = 2\n"),
    ("f", "w/docs/guide.md", "g\n"),
    # A name the reference grammar reads as `docs/n` at line 1.
    ("f", "w/docs/n", "n\n"),
    ("f", "w/docs/n:1", "n\n"),
    ("d", "v", ""),
    ("d", "v/src", ""),
    ("f", "v/src/ok.py", "X = 2\n"),
    ("d", "elsewhere", ""),
)

#: A tree no machine has.
DEAD = "/bm-no-such-root/tree"

HOME_RULE = "home_checkout"
SAME = "caller_checkout_same_project"
STAND = "project_checkout"
NONE = "no_live_checkout"

CHECKOUTS: dict[str, Any] = {
    "k1": {"project": "P009", "remotes": [], "views": [["m1", "@/w"]]},
    "k2": {"project": "P009", "remotes": [], "views": [["m1", "@/v"]]},
}

SHA_W = "c" * 40
SHA_V = "d" * 40
HEADS = {"@/w": SHA_W, "@/v": SHA_V, "w": "e" * 40}

BODY = "See src/ok.py and docs/guide.md; `run` in `src/ok.py`, `gone` in `src/ok.py`."
PLAIN = "a preference with nothing to check"


def wld(
    anchors: dict[int, list[Any]] | None = None,
    *,
    live: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """The world: each record of `anchors` homed in P009 at k1 and read
    where its ``[root, rule]`` says; k1's live view the tree ``@/w`` and
    k2's ``@/v`` unless `live` says."""
    anchors = anchors or {}
    return {
        "machine": "m1",
        "homes": {ulid(n): ["P009", "k1"] for n in anchors},
        "checkouts": CHECKOUTS,
        "live": {"k1": "@/w", "k2": "@/v"} if live is None else live,
        "anchors": {ulid(n): a for n, a in anchors.items()},
        "canonical": {},
        "translate": {},
    }


def mv(
    n: Any,
    *between: dict[str, Any],
    who: dict[str, Any] | None = None,
    w: dict[str, Any] | None = None,
    cwd: str | None = "@/w",
    heads: dict[str, str] | None = None,
    **args: Any,
) -> dict[str, Any]:
    """One `memory_verify` of record `n` with the arguments `args`."""
    return {
        "call": "memory_verify",
        "session": None,
        "id": ulid(n) if type(n) is int and n < 100 else n,
        "args": args,
        "cwd": cwd,
        "caller": caller("P009", "k1") if who is None else who,
        "world": wld() if w is None else w,
        "heads": HEADS if heads is None else heads,
        "between": list(between),
    }


def at(n: int, root: str | None = "@/w", rule: str = HOME_RULE) -> dict[str, Any]:
    return wld({n: [root, rule]})


REPO = {"cwd": "/w", "repo": "r", "branch": "main"}
LIVE = {**REPO, "worktree_root": "w"}
#: A tree recorded with no repository.
BARE = {"cwd": "/w", "worktree_root": "w"}
#: What is no list of `str`.
MISTYPED: tuple[Any, ...] = ("src/ok.py", ["src/ok.py", 1], {}, 0, [None])
#: Spellings whose target follows the mode, the root and the list.
SPELLED = ["src/ok.py:12", "docs/n:1", "docs/n:2"]
GONE = {**REPO, "worktree_root": DEAD}


def cases() -> list[dict[str, Any]]:
    return [
        {
            # A homed record is read where its anchor says: the paths
            # and claims given are checked there, the stamp names the
            # anchor's HEAD, and a second verify that passes nothing
            # keeps what the first stored.
            "name": "whole_homed",
            "steps": [
                put(1, body=BODY, origin=REPO),
                home_row(1),
                mv(
                    1,
                    w=at(1),
                    note="read by hand",
                    verified_paths=["src/ok.py", "docs/guide.md"],
                    verified_commits=["abc1234"],
                    verified_versions=["1.2.3"],
                    verified_absent_paths=["src/gone.py"],
                    claims=["src/ok.py::X = 1", "src/ok.py::run", "!src/gone.py"],
                ),
                mv(1, w=at(1)),
                mv(1, w=at(1), verified_paths=[], claims=[], path_mode="literal"),
                mv(1, w=at(1), verified_paths=["src/other.py"], path_mode="reference"),
                # read at the other checkout: a stand-in convicts nothing
                mv(1, w=at(1, "@/v", STAND)),
                mv(1, w=at(1, None, NONE)),
                mv(1, w=at(1, "@/v", SAME)),
                # the targets follow the mode, the anchor's root and
                # which list a spelling came in
                mv(
                    1,
                    w=at(1),
                    verified_paths=SPELLED,
                    verified_absent_paths=["src/gone.py:3"],
                ),
                mv(1, w=at(1), verified_paths=SPELLED, path_mode="literal"),
                mv(1, w=at(1), verified_paths=["docs/n:1"], path_mode="literal"),
                mv(1, w=at(1), verified_paths=SPELLED, path_mode="reference"),
                # a path spelled under the recorded tree, read at the anchor
                put(
                    3, body=f"See {DEAD}/src/ok.py and {DEAD}/src/gone.py.", origin=GONE
                ),
                home_row(3),
                mv(3, w=at(3)),
                mv(3, w=at(3), verified_paths=[f"{DEAD}/src/ok.py"]),
                mv(3, w=at(3), verified_paths=[f"{DEAD}/src/gone.py"]),
                # a file every POSIX machine has: under the recorded tree
                # it is another checkout's and not read, else it is cited
                put(
                    4, body="See /etc/passwd.", origin={**REPO, "worktree_root": "/etc"}
                ),
                put(5, body="See /etc/passwd.", origin=REPO),
                home_row(4),
                home_row(5),
                mv(4, w=at(4)),
                mv(5, w=at(5)),
            ],
        },
        {
            # What each gate refuses, in the handler's order, and that a
            # refusal writes nothing.
            "name": "whole_refusals",
            "steps": [
                put(1, body=BODY, origin=REPO),
                put(2, body=BODY, origin=REPO, claims=["src/ok.py::X = 1"]),
                home_row(1),
                home_row(2),
                mv(9),
                mv(1, w=at(1), verified_commits=["a"] * 65),
                mv(1, w=at(1), note="n" * 801),
                mv(1, w=at(1), verified_paths=["src/ok.py"], path_mode="exact"),
                mv(1, w=at(1), verified_paths=["src/gone.py", "src/ok.py"]),
                mv(1, w=at(1), claims=["src/ok.py::X = 2"]),
                mv(1, w=at(1)),
                mv(1, w=at(1), verified_paths=[]),
                mv(1, w=at(1), verified_absent_paths=["src/gone.py"]),
                # stored claims the tree read now contradicts
                mv(2, w=at(2, "@/v")),
                mv(2, w=at(2, "@/v", STAND)),
                mv(2, w=at(2, "@/v"), claims=["src/ok.py::X = 2"]),
                mv(2, w=at(2, "@/v")),
                mv(2, w=at(2)),
            ],
        },
        {
            # A record with no home row is read at the worktree its
            # origin recorded; a caller inside that tree is resolved and
            # the verify homes the record there, a caller elsewhere or
            # nowhere is not resolved and the stamp is all that lands.
            "name": "whole_unhomed",
            "steps": [
                *(put(n, body=BODY, origin=LIVE) for n in (1, 2, 3, 4)),
                put(5, body=PLAIN),
                put(6, body=BODY, origin=GONE),
                mv(1, verified_paths=["src/ok.py"], claims=["src/ok.py::X = 1"]),
                mv(1, w=at(1)),
                mv(2, cwd="@/w/src", verified_paths=["src/ok.py"]),
                mv(3, cwd="@/v", verified_paths=["src/ok.py"]),
                mv(3, cwd=None, verified_paths=["src/gone.py"]),
                mv(4, cwd=None, verified_paths=["src/ok.py"]),
                mv(4, w=wld(live={"k1": "@/v"})),
                mv(4, who=caller("P009", "k1", outcome="unresolved")),
                mv(5, note="still so"),
                mv(5, cwd=None),
                mv(6, verified_paths=["src/gone.py"]),
                mv(6, cwd=DEAD),
                # nothing attested of a body that cites the live tree
                put(7, body=BODY, origin=LIVE),
                mv(7),
                mv(7, verified_paths=SPELLED, verified_absent_paths=["src/gone.py:3"]),
                # a tree recorded with no repository still names its HEAD
                put(8, body=PLAIN, origin=BARE),
                mv(8),
                # an anchor for a record the store has no home row for:
                # the verify does not home it
                put(9, body=BODY, origin=LIVE),
                # a root spelled from HOME: the evidence and unseen gates
                # expand it, the claims gate and the root's own test do not
                put(10, body=BODY, origin={**REPO, "worktree_root": "~/../w"}),
                mv(10),
                mv(10, verified_paths=SPELLED, claims=["src/ok.py::X = 1"]),
                mv(10, verified_paths=SPELLED),
                mv(10, cwd="@/v"),
                mv(9, w=at(9), verified_paths=["src/ok.py"]),
            ],
        },
        {
            # Arguments of another type than the signature's, as a call
            # that skipped the tool's validation gives them.
            "name": "whole_arguments",
            "steps": [
                put(1, body=PLAIN),
                put(2, body=BODY, origin=REPO, claims=["src/ok.py::X = 1"]),
                home_row(1),
                home_row(2),
                *(mv(1, w=at(1), note=v) for v in (5, ["n"], "", False)),
                *(
                    mv(1, w=at(1), **cast("dict[str, Any]", {name: v}))
                    for name in (
                        "verified_paths",
                        "verified_commits",
                        "verified_versions",
                        "verified_absent_paths",
                    )
                    for v in MISTYPED
                ),
                mv(1, w=at(1), note=5, verified_paths="x", claims="x", path_mode=5),
                mv(1, w=at(1), verified_paths="x", claims="x", path_mode=5),
                mv(1, w=at(1), claims="x", path_mode=5),
                *(
                    mv(1, w=at(1), path_mode=v)
                    for v in (None, 5, ["auto"], "Auto", "", True)
                ),
                *(
                    mv(2, w=at(2), claims=v)
                    for v in (
                        "src/ok.py::X = 1",
                        ["src/ok.py", 1],
                        [None],
                        1,
                        True,
                        0.5,
                        {"a": 1},
                    )
                ),
                # a falsy value of another type clears the claims
                mv(2, w=at(2), claims=""),
                mv(2, w=at(2), claims=["src/ok.py::X = 1"]),
                mv(2, w=at(2), claims=0),
                mv(2, w=at(2), claims=["src/ok.py::X = 1"]),
                mv(2, w=at(2), claims={}),
                mv(2, w=at(2), claims=["src/ok.py::X = 1"]),
                mv(2, w=at(2), claims=False),
                mv(2, w=at(2), claims=["src/ok.py::X = 1"]),
                mv(2, w=at(2), claims=0.0),
                # with nothing cited, the clear lands
                put(3, body=PLAIN, origin=REPO, claims=["src/ok.py::X = 1"]),
                home_row(3),
                mv(3, w=at(3), claims=0),
                mv(3, w=at(3), claims=["src/ok.py::X = 1"]),
                mv(3, w=at(3), claims=""),
                # an unseen path is refused before the claims' type
                mv(2, w=at(2), verified_paths=["src/gone.py"], claims="x"),
                *(mv(v, w=at(1)) for v in (None, 500, True, 1.5, ["a"], {"a": 1}, "")),
            ],
        },
        {
            # Another writer's stamp between the snapshot and this one:
            # the stale payload and its event, nothing written; a disk
            # failure under the witness is the handler's ValueError.
            "name": "whole_stale",
            "steps": [
                put(1, body=PLAIN),
                home_row(1),
                mv(1, verify(1), w=at(1), note="late"),
                mv(1, w=at(1), who=caller("P009", "k1", refuse="os")),
                mv(1, w=at(1), who=caller("P009", "k1", refuse=True)),
                mv(1, w=at(1), who=caller("P009", "k1", head=None)),
            ],
        },
    ]


def _at(value: Any, root: str) -> Any:
    if isinstance(value, str):
        return value.replace("@", root)
    if isinstance(value, list):
        return [_at(v, root) for v in value]
    if isinstance(value, dict):
        return {_at(k, root): _at(v, root) for k, v in value.items()}
    return value


def _build(root: str) -> None:
    for kind, rel, text in TREE:
        path = os.path.join(root, rel)
        if kind == "d":
            os.mkdir(path)
        else:
            Path(path).write_text(text, encoding="utf-8", newline="")


def _no_commit(root: str, sha: str) -> bool:
    raise AssertionError(f"holds_commit({root!r}, {sha!r})")


def _verify(store: Any, step: dict[str, Any], root: str) -> dict[str, Any]:
    step = _at(step, root)
    who = step["caller"]
    made = Caller(
        location=cast(
            "Any",
            SimpleNamespace(session=who["session"], head=who["head"], history=None),
        ),
        resolution=Resolution(
            who["outcome"], who["project"], who["checkout"], "stamped"
        ),
        model=cast("Any", _StampModel(store, who["refuse"])),
    )
    recorder = _Recorder()
    turns: list[None] = []

    def anchoring(_store: Any, _config: Any) -> Any:
        for sub in step["between"]:
            _one(store, sub)
        model = cast("Any", _Model(step["world"], []))
        return va.Anchoring(model, made.resolution), made

    deps = SimpleNamespace(
        store=store,
        recorder=recorder,
        config=None,
        sessions=SimpleNamespace(for_request=lambda ctx: None),
    )
    with (
        mock.patch.multiple(
            hv,
            _advance_turn=lambda state, rec: turns.append(None),
            request_cwd=lambda: step["cwd"],
            caller_anchoring=anchoring,
            head_sha=lambda path: step["heads"].get(str(path)),
        ),
        mock.patch.object(va, "holds_commit", _no_commit),
    ):
        got = asyncio.run(
            hv.memory_verify(cast("Any", deps), step["id"], **step["args"])
        )
    return {
        "result": _payload(got).replace(root, "@"),
        "events": _payload(recorder.events).replace(root, "@"),
        "turns": len(turns),
    }


def generate() -> dict[str, bytes]:
    lines: list[dict[str, Any]] = [
        {
            "fixture": "handlers_verify_whole",
            "engine_version": ENGINE,
            "store_id": STORE_ID,
            "pragmas": list(PRAGMAS),
            "tree": [list(e) for e in TREE],
            "home": "@/home",
            "head": HEAD,
        }
    ]
    with world(), tempfile.TemporaryDirectory() as scratch:
        root = os.path.join(os.path.realpath(scratch), "R")
        os.mkdir(root)
        _build(root)
        py = [rel for kind, rel, _ in TREE if kind == "f" and rel.endswith(".py")]
        lines[0]["nb"] = {rel: _bindings(Path(root) / rel) for rel in py}
        lines[0]["ns"] = {rel: _names(Path(root) / rel) for rel in py}

        def one(store: Any, step: dict[str, Any]) -> Any:
            if step["call"] == "memory_verify":
                return _verify(store, step, root)
            return _one(store, step)

        def refusal(exc: BaseException, step: dict[str, Any]) -> dict[str, Any]:
            said = _refusal(exc)
            if said["text"] is not None:
                said["text"] = said["text"].replace(root, "@")
            return said

        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        env["HOME"] = os.path.join(root, "home")
        with mock.patch.dict(os.environ, env, clear=True), contextlib.chdir(root):
            runs = [run_case(c, one, refusal) for c in cases()]
        if root in json.dumps(runs):
            raise AssertionError("a run holds the scratch root")
    opened = runs[0]["opened"]
    for run in runs:
        if run.pop("opened") != opened:
            raise AssertionError(f"{run['case']} opened another state")
    lines[0]["opened"] = opened
    lines += runs
    return {"handlers_verify_whole.jsonl": _lines(lines)}
