"""Fixtures: a history reader's raise through its callers
(``history_channel.jsonl``, not gated).

The native build reads them in
``native/crates/bettermemory-core/tests/golden_history_channel.rs``: the
error channel of `HistoryReader`, `IndependentReader`, `AnswerHistory`
and `location_git::walk`, and the impls of those traits for
`RepositoryHistory`. Each row has a history whose ``n``-th question
raises (``at``; 0 never), records the questions asked in order, and
pins what the caller answered or raised and what it wrote, so a
question asked after the raise, or a row written after it, shows.

Rows, by ``k``:

- ``witness``: a sequence of `gen_membership_writes` (the reference
  model over `gen_membership_core`'s recording store, its store calls
  and rows per step, the tables' digest after) whose history is one of
  the header's ``histories``: ``[fingerprint, {commit: blobs}, raise]``,
  ``raise`` being ``{"at", "class", "arg", "str"}`` or null. ``q`` holds
  the history's questions in order. `_add_witness` reads the
  fingerprint and the blobs before its put: a raise writes no
  ``project_witness`` and no ``project_blobs`` row.
- ``views``: a case of `gen_membership_views` (`_holds`, `_held`,
  `_rewritten`, `_specific`, `_most_specific`; and `_continuity` and
  `_confirms`, whose `holds` raise), whose history spec may carry
  ``raise``; each step's ``hc`` holds the questions asked.
- ``answer``: `location.answer` over a real `RepositoryHistory` of a
  loose object store written byte by byte (`gen_repository_history_readers`'
  loose repository), its object reader wrapped so that its ``at``-th
  call raises ``class`` of ``arg``. ``q`` holds the history's
  questions, ``r`` the reader's calls (by name), ``o`` ``{"r": the
  answer as JSON text}`` or ``{"raise": class, "str": str(exc)}``. The
  reader is swept over every call of the question's reading: in the
  ``walk`` and ``tips`` questions the raise lands in `holds_objects`,
  the walk's parents and fingerprints and `blobs` (every commit the
  asked commits and `reachable_among` read was walked first, and
  `RepositoryHistory` answers those from its cache); in ``nowalk``
  (no HEAD and no tips, so the walk reads nothing) it lands in the
  asked commit's fingerprint and parents, in `reachable_among` and in
  `blobs`. No question follows it.
- ``reader``: a repository of `gen_repository_history_readers` (the
  loose and the packed one, its tree in ``t``) asked ``reachable_among``
  (``{"keys", "pairs", "bounded"}``; ``{"many": n}`` stands for the
  ids ``format(i, "040x")`` for i from 1 to n, more than `WALK_LIMIT`,
  so ``bounded`` is true), ``expand`` (its dict as pairs, in order) and
  ``independent`` (sorted, or null), each step ``[method, arg]`` or,
  where git is handed the ids, ``[method, arg, git]`` with git's
  scripted answer; ``g`` lists the arguments git was handed.

No row depends on the Python release, the platform or a library
version: every raise is scripted, every path is relative to a scratch
root no row records, and git is never run (its answers to
``independent`` are scripted, and the environment it would be handed,
which names the platform's null device, is not recorded).
"""

from __future__ import annotations

import json
import os
import tempfile
from typing import Any
from unittest import mock

from bettermemory import _git, gitfile_rule, gitobjects, location, location_git

from . import gen_membership_views as gmv
from . import gen_membership_writes as gmw
from ._common import jsonl
from .gen_gitobjects_files import _abs
from .gen_gitobjects_reader import _build
from .gen_membership_core import _p, _w
from .gen_repository_history_readers import _loose_case, _packed_case
from .gen_store_files import host_fact

_CLASSES: dict[str, type[Exception]] = {
    "ValueError": ValueError,
    "OSError": OSError,
    "KeyError": KeyError,
}

#: The classes a sweep rotates through, by the raise's position.
_ROTATION = ["ValueError", "OSError", "KeyError"]


def _raise(at: int, cls: str, arg: str) -> dict[str, Any]:
    """A raise spec: the ``at``-th question raises ``cls(arg)``, whose
    `str` is recorded beside it (a KeyError's is its argument's repr)."""
    return {"at": at, "class": cls, "arg": arg, "str": str(_CLASSES[cls](arg))}


def _exc(spec: dict[str, Any]) -> Exception:
    return _CLASSES[spec["class"]](spec["arg"])


class _Asked:
    """Counts the questions of one history and raises at the spec's."""

    def __init__(self, spec: dict[str, Any] | None) -> None:
        self.spec = spec
        self.n = 0

    def ask(self) -> None:
        self.n += 1
        if self.spec is not None and self.n == self.spec["at"]:
            raise _exc(self.spec)


# ---------------------------------------------------------------------------
# witness: `_add_witness` over `gen_membership_writes`' sequences
# ---------------------------------------------------------------------------


class _WitnessHistory(gmw._History):
    def __init__(
        self,
        fingerprint: str | None,
        blobs: dict[str, list[str]],
        spec: dict[str, Any] | None,
        log: list[Any],
    ) -> None:
        super().__init__(fingerprint, blobs)
        self._asked = _Asked(spec)
        self._log = log

    def fingerprint(self, commit: str) -> str | None:
        self._log.append(["fingerprint", commit])
        self._asked.ask()
        return super().fingerprint(commit)

    def blobs(self, commit: str) -> list[str]:
        self._log.append(["blobs", commit])
        self._asked.ask()
        return super().blobs(commit)


_C1, _C2, _C3 = gmw._hex(1), gmw._hex(2), gmw._hex(3)
_WITNESS_BLOBS = {_C1: ["b2", "b1", "b2"], _C2: ["b3"], _C3: ["b4", "b5"]}

#: name -> [fingerprint, {commit: blobs}, raise]; the Rust test holds the
#: same through the header.
_HISTORY_SPECS: dict[str, Any] = {
    "clean": ["fp1", _WITNESS_BLOBS, None],
    **{
        f"at{n}": ["fp1", _WITNESS_BLOBS, _raise(n, _ROTATION[n % 3], f"read {n}")]
        for n in (1, 2, 5, 6)
    },
}

_WITNESS_TABLES: dict[str, list[Any]] = {
    "projects": [_p("P001", "root"), _p("P002", "other")],
    "project_witnesses": [
        {**_w("P002", gmw._hex(9), 1), "source": "s", "fingerprint": None}
    ],
    "project_blobs": [{"project": "P002", "blob": "b0", "witness": gmw._hex(9)}],
}


def _witness_rows() -> list[dict[str, Any]]:
    rows = []
    for name, (fp, blobs, spec) in _HISTORY_SPECS.items():
        log: list[Any] = []
        hist = _WitnessHistory(fp, blobs, spec, log)
        steps: list[dict[str, Any]] = [
            {"op": "add_witness", "a": ["P001", _C1, "head", name]},
            {"op": "add_witness", "a": ["P001", _C2, "head", name]},
            {
                "op": "call",
                "a": {"ops": [{"op": "add_witness_in", "a": ["P001", _C3, "x", name]}]},
            },
        ]
        with mock.patch.dict(gmw._HISTORIES, {name: hist}):
            seq = gmw._sequence(f"witness {name}", _WITNESS_TABLES, steps)
        rows.append({"k": "witness", **seq, "q": log})
    return rows


# ---------------------------------------------------------------------------
# views: `_holds`, `_held`, `_rewritten`, `_specific`
# ---------------------------------------------------------------------------


class _ViewsHistory(gmv._History):
    def __init__(self, spec: dict[str, Any], calls: list[Any]) -> None:
        super().__init__(spec, calls)
        self._asked = _Asked(spec.get("raise"))

    def holds(self, commits: Any) -> set[str]:
        got = super().holds(commits)
        self._asked.ask()
        return got

    def fingerprint(self, commit: str) -> str | None:
        got = super().fingerprint(commit)
        self._asked.ask()
        return got

    def parents(self, commit: str) -> list[str]:
        got = super().parents(commit)
        self._asked.ask()
        return got

    def reachable_among(self, commits: Any) -> Any:
        got = super().reachable_among(commits)
        self._asked.ask()
        return got


def _views_history(spec: Any, calls: list[Any]) -> Any:
    if spec is not None and "raise" in spec:
        if spec.get("git"):
            raise AssertionError("a raising history is never git's")
        return _ViewsHistory(spec, calls)
    return gmv._history(spec, calls)


def _views_rows() -> list[dict[str, Any]]:
    a, c, d = ("a" * 40, "c" * 40, "d" * 40)
    tables = {
        "projects": [gmv._p("P1"), gmv._p("P2")],
        "project_witnesses": [
            gmv._w("P1", a, 1, "fa"),
            gmv._w("P2", c, 2, "fc"),
            gmv._w("P2", d, 3, None),
        ],
    }
    hist: dict[str, Any] = {
        "holds": [a, c],
        "fp": {"h1": "fa", "h2": "fc", "h3": "", "h4": "fa"},
        "parents": {"h1": ["h2", "h3"], "h2": ["h4"], "h3": ["h4"]},
        "reach": {a: [c], c: []},
        "bounded": False,
    }
    born = {"head": "h1"}

    def at(n: int) -> dict[str, Any]:
        return {**hist, "raise": _raise(n, _ROTATION[n % 3], f"view {n}")}

    steps: list[tuple[str, dict[str, Any]]] = [
        ("holds", {"hist": at(1), "commits": [c, a]}),
        ("holds", {"hist": at(1), "commits": []}),
        ("held", {"loc": born, "hist": at(1)}),
        ("held", {"loc": born, "hist": at(2)}),
    ]
    for n in (1, 2, 4, 8, 9):
        steps.append(("rewritten", {"loc": born, "hist": at(n)}))
    held = {"P1": [a], "P2": [c]}
    for op in ("specific", "most_specific"):
        steps.append((op, {"held": held, "hist": at(1), "ancestry": None}))
        steps.append((op, {"held": held, "hist": at(2), "ancestry": None}))
        steps.append((op, {"held": {"P1": [a]}, "hist": at(1), "ancestry": None}))
    with mock.patch.object(gmv, "_history", _views_history):
        case = gmv._case("views", tables, steps)
    return [{"k": "views", **case}, _continuity_row()]


def _continuity_row() -> dict[str, Any]:
    """`_continuity` and `_confirms` with a history raising at its n-th
    `holds`: the last HEAD's (``KH``), and the witness commits'
    `_confirms` reads, alone or for a checkout with neither token nor
    last HEAD (``KI``)."""
    c1 = "c1" + "0" * 38
    tables = {
        "projects": [gmv._p("P1")],
        "checkouts": [
            gmv._k("KH", "P1", token=None, last_head="aaa"),
            gmv._k("KI", "P1", token=None, last_head=None),
        ],
        "project_witnesses": [gmv._w("P1", c1, 1)],
    }

    def at(holds: list[str], n: int) -> dict[str, Any]:
        return {"holds": holds, "raise": _raise(n, _ROTATION[n % 3], f"holds {n}")}

    steps: list[tuple[str, dict[str, Any]]] = []
    for holds in (["aaa"], []):
        for n in (1, 2):
            steps.append(
                (
                    "continuity",
                    {"k": "KH", "loc": {"head": "bbb"}, "hist": at(holds, n)},
                )
            )
    for n in (1, 2):
        steps.append(
            ("continuity", {"k": "KI", "loc": {"stamps": []}, "hist": at([c1], n)})
        )
    for holds in ([c1], []):
        steps.append(("confirms", {"k": "KH", "loc": {}, "hist": at(holds, 1)}))
        steps.append(("confirms", {"k": "KH", "loc": {}, "hist": at(holds, 2)}))
    with mock.patch.object(gmv, "_history", _views_history):
        case = gmv._case("continuity", tables, steps)
    return {"k": "views", **case}


# ---------------------------------------------------------------------------
# answer: `location.answer` over a RepositoryHistory whose reader raises
# ---------------------------------------------------------------------------


class _Reader:
    """An object reader whose ``at``-th call (an attribute read:
    `complete` and `name_length` are properties) raises."""

    def __init__(
        self, real: Any, spec: dict[str, Any] | None, calls: list[str]
    ) -> None:
        self._real = real
        self._asked = _Asked(spec)
        self._calls = calls

    def __getattr__(self, name: str) -> Any:
        self._calls.append(name)
        self._asked.ask()
        return getattr(self._real, name)


def _history_class(
    spec: dict[str, Any] | None, questions: list[Any], calls: list[str]
) -> type:
    """`RepositoryHistory` over a `_Reader`, each question `answer` asks
    recorded; the parents `reachable_among` reads inside its traversal
    are its own, not the caller's questions."""
    depth = [0]

    def asked(name: str, arg: Any, read: Any) -> Any:
        if depth[0] == 0:
            questions.append([name, arg])
        depth[0] += 1
        try:
            return read()
        finally:
            depth[0] -= 1

    class History(location_git.RepositoryHistory):
        def __init__(self, common_dir: str) -> None:
            super().__init__(common_dir)
            reader = _Reader(gitobjects.ObjectReader(common_dir), spec, calls)
            self._reader = reader  # type: ignore[assignment]

        def holds_objects(self, ids: Any) -> set[str]:
            return asked(
                "holds_objects",
                list(ids),
                lambda: super(History, self).holds_objects(ids),
            )

        def fingerprint(self, commit: str) -> str | None:
            return asked(
                "fingerprint", commit, lambda: super(History, self).fingerprint(commit)
            )

        def parents(self, commit: str) -> Any:
            return asked(
                "parents", commit, lambda: super(History, self).parents(commit)
            )

        def reachable_among(self, commits: Any) -> Any:
            return asked(
                "reachable_among",
                list(commits),
                lambda: super(History, self).reachable_among(commits),
            )

        def blobs(self, commit: str) -> Any:
            return asked("blobs", commit, lambda: super(History, self).blobs(commit))

        def independent(self, commits: Any) -> Any:
            raise AssertionError("no question asks git")

    return History


def _loose() -> tuple[list[Any], list[str]]:
    case = _loose_case()
    shas = [s[1] for s in case["s"] if s[0] == "fingerprint"][:3]
    return case["t"], shas


def _answer_one(
    tree: list[Any], question: dict[str, Any], cap: dict[str, Any], spec: Any
) -> dict[str, Any]:
    questions: list[Any] = []
    calls: list[str] = []

    def git(common: str, args: Any, stdin: bytes | None = None) -> bytes | None:
        raise AssertionError(f"git asked: {args}")

    with tempfile.TemporaryDirectory() as tmp:
        root = os.fsencode(os.path.realpath(tmp))
        _build(root, tree)
        common = os.fsdecode(_abs(root, "g"))
        capture = location_git.Capture(
            cwd=os.fsdecode(root),
            state="repo",
            kind="primary",
            git_dir=common,
            common_dir=common,
            head=cap["head"],
            ref_tips=tuple(cap["ref_tips"]),
        )
        with (
            mock.patch.object(gitfile_rule, "_git_is_at_least", lambda r: (2, 54) >= r),
            mock.patch.object(gitfile_rule, "_reads_compat", lambda: True),
            mock.patch.object(location_git, "_git", git),
            mock.patch.object(
                location, "RepositoryHistory", _history_class(spec, questions, calls)
            ),
        ):
            try:
                out = location.answer(question, {}, capture)
                o: dict[str, Any] = {"r": json.dumps(out)}
            except (ValueError, OSError, KeyError) as exc:
                o = {"raise": type(exc).__name__, "str": str(exc)}
    return {"raise": spec, "q": questions, "r": calls, "o": o}


def _answer_rows() -> list[dict[str, Any]]:
    tree, (c1, c2, c3) = _loose()
    rows = []
    cases: list[tuple[str, dict[str, Any], dict[str, Any]]] = [
        (
            "walk",
            {"held": [c1, "0" * 40], "commits": [c2], "ancestry": [c3, c1]},
            {"head": c3, "ref_tips": []},
        ),
        ("tips", {"walk": True}, {"head": None, "ref_tips": [c2, c1]}),
        # No head and no tips: the walk reads nothing, so the asked
        # commit's fingerprint and parents and `reachable_among`'s
        # parents read the object reader afresh, and the sweep lands in
        # each of them as well as in `blobs`.
        (
            "nowalk",
            {"commits": [c2], "ancestry": [c3, c1], "blobs": [c3]},
            {"head": None, "ref_tips": []},
        ),
    ]
    for name, question, cap in cases:
        clean = _answer_one(tree, question, cap, None)
        for n in range(len(clean["r"]) + 1):
            spec = None if n == 0 else _raise(n, _ROTATION[n % 3], f"reader {n}")
            row = clean if n == 0 else _answer_one(tree, question, cap, spec)
            if n and "raise" not in row["o"]:
                raise AssertionError(f"{name} at {n}: no raise")
            rows.append(
                {"k": "answer", "name": name, "question": question, "cap": cap, **row}
            )
    return rows


# ---------------------------------------------------------------------------
# reader: `reachable_among`, `expand` and `independent` of a real
# `RepositoryHistory`
# ---------------------------------------------------------------------------

#: More full ids than `WALK_LIMIT` lets `reachable_among` read: ids held
#: nowhere, so each reads no parents, and the one past the bound sets
#: ``bounded``. The Rust test spells the same ids from ``{"many": n}``.
_MANY = location_git.WALK_LIMIT + 1


def _many(n: int) -> list[str]:
    return [format(i, "040x") for i in range(1, n + 1)]


def _unmany(arg: Any) -> list[str]:
    return _many(arg["many"]) if isinstance(arg, dict) else list(arg)


def _reader_answer(history: Any, method: str, arg: Any) -> Any:
    try:
        if method == "reachable_among":
            reach = history.reachable_among(_unmany(arg))
            return {
                "keys": sorted(reach),
                "pairs": sorted([c, f] for c, of in reach.items() for f in of),
                "bounded": reach.bounded,
            }
        if method == "expand":
            return [[g, f] for g, f in history.expand(arg).items()]
        if method == "independent":
            got = history.independent(arg)
            return None if got is None else sorted(got)
    except (ValueError, OSError, KeyError) as exc:
        return {"raise": type(exc).__name__, "message": str(exc)}
    raise AssertionError(method)


def _reader_row(name: str, case: dict[str, Any], steps: list[Any]) -> dict[str, Any]:
    """One repository's steps ``[method, arg]``, or ``[method, arg,
    git]`` for an ``independent`` that hands git its ids, ``git`` being
    git's scripted answer (``{"rc", "o"}``, or null where git cannot
    run); ``g`` lists the arguments git was handed."""
    script = [s[2] for s in steps if len(s) > 2]
    runs: list[Any] = []

    def run_git(args: Any, **kw: Any) -> Any:
        runs.append(list(args))
        got = script.pop(0)
        if got is None:
            return None
        return mock.Mock(returncode=got["rc"], stdout=got["o"], stderr="")

    def git(common: str, args: Any, stdin: bytes | None = None) -> bytes | None:
        raise AssertionError(f"git asked: {args}")

    with tempfile.TemporaryDirectory() as tmp:
        root = os.fsencode(os.path.realpath(tmp))
        _build(root, case["t"])
        common = os.fsdecode(_abs(root, "g"))
        with (
            mock.patch.object(gitfile_rule, "_git_is_at_least", lambda r: (2, 54) >= r),
            mock.patch.object(gitfile_rule, "_reads_compat", lambda: True),
            mock.patch.object(location_git, "_git", git),
            mock.patch.object(_git, "run_git", run_git),
            mock.patch.object(_git, "log_nonzero_exit", lambda *a: None),
        ):
            history = location_git.RepositoryHistory(common)
            answers = [_reader_answer(history, s[0], s[1]) for s in steps]
    if script:
        raise AssertionError(f"{name}: a git answer never read")
    return {
        "k": "reader",
        "name": name,
        "t": case["t"],
        "s": steps,
        "a": answers,
        "g": runs,
    }


def _reader_steps(commits: list[str], others: list[str], many: bool) -> list[Any]:
    c1, c2, c3 = commits
    absent = "0123456789abcdef0123456789abcdef01234567"
    bound = [["reachable_among", {"many": _MANY}]] if many else []
    return [
        ["reachable_among", [c3, c1]],
        ["reachable_among", [c1, c2.upper(), c3[:7], absent]],
        ["reachable_among", [c2]],
        ["reachable_among", []],
        *bound,
        ["expand", [c3, c1.upper(), c2[:7], absent, others[0][:9], c1 + "0", c3]],
        ["expand", []],
        ["independent", [c3, c1, c2.upper()], {"rc": 0, "o": f"{c3}\n"}],
        ["independent", [c1, c2], {"rc": 0, "o": f"{c1}\n{c2}\n"}],
        ["independent", [c1, c2], None],
        ["independent", [c1, c2], {"rc": 128, "o": ""}],
        ["independent", [c1, c1[:7]]],
    ]


def _reader_rows() -> list[dict[str, Any]]:
    rows = []
    # The bound is read once: past it no object is read.
    for case, many in ((_loose_case(), True), (_packed_case(), False)):
        asked = [s[1] for s in case["s"] if s[0] == "fingerprint"]
        steps = _reader_steps(asked[:3], asked[5:6], many)
        rows.append(_reader_row(case["name"], case, steps))
    return rows


def generate() -> dict[str, bytes]:
    tree, _ = _loose()
    rows = _witness_rows() + _views_rows() + _answer_rows() + _reader_rows()
    header = {
        "fixture": "history_channel",
        "cases": len(rows),
        "histories": _HISTORY_SPECS,
        "t": tree,
    }
    data = jsonl([header, *rows])
    if leak := host_fact(data):
        raise AssertionError(f"history_channel holds a host fact: {leak}")
    return {"history_channel.jsonl": data}
