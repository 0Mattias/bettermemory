"""Fixtures: the pure gates of `handlers.verify` (``handlers_verify_args.jsonl``,
``handlers_verify_args_unicode.jsonl``, ``handlers_verify_gates.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/handlers/verify.rs``. This pins it
to `_check_verify_args` (with `_MAX_VERIFIED_ENTRIES`,
`_MAX_VERIFIED_ITEM_LEN`, `_NOTE_MAX_LEN` and `_ATTESTATION_REMEDY`),
`_refuse_stale_stored_claims`, `_refuse_unverifiable_stored_attestations`,
`_relative_to_root`, `_refuse_evidence_free_stamp`, `_record_root`,
`_within` and `_is_callers_tree`.

One JSON object per line, keys sorted, ASCII; the first line is a header
with ``count``. Each case answers ``o``: the ValueError's message, or null
where the gate passes (the helpers: their value).

The args files: ``note`` and ``lists`` (four, in the order of the
signature) are each null, a string, a list of strings, or ``{"wrong": x}``
(a value of the wrong type, `x` itself). A long string is spelled
``{"r": [[unit, count], ...]}``, the units repeated and joined. Rows whose
inputs hold text past ASCII go in ``_unicode`` (`find_control_tokens`
reads the Unicode data).

The gates files are POSIX only; ``_python`` holds the cases whose
`Path.resolve` meets the link loop, where 3.11 and 3.12 raise RuntimeError
(recorded ``{"raised": "RuntimeError"}``) and 3.13 resolves. Both: the paths resolve through `posixpath`, and
`ntpath` asks Windows itself. Every case runs over one tree, in the header
(``dirs``, ``files``, ``links`` as ``[name, target]``), made in a scratch
folder spelled ``@`` in every row; `os.getcwd` answers ``@/tree`` (or
raises, ``nocwd``). The checks the gates call are stubs, and each case
records what they were asked in ``calls``:

- ``stale``: `load_claims` gives one claim per ``stored`` name, rendered
  ``claim <name>``; `check_claim` answers ``fail[name]`` or None and is
  recorded as ``[name, str(root)]``; `claim_reason_is_indeterminate` is
  true of a reason starting ``?``;
- ``att``: `unverifiable_attestations` answers ``unseen`` and is recorded
  as ``["anchor"]`` or ``["root", worktree_root]``;
- ``evid``: `_worktree_root_is_live` answers ``live`` (recorded
  ``["live", root]``), `detect_path_drift` the ``drift`` lists (recorded
  ``["anchor"]`` or ``["root", worktree_root]``);
- ``rel``, ``within``, ``tree``: the helper over ``a`` and ``b``;
- ``record``: an origin (``origin`` false: none) with ``wt``, and
  ``anchoring`` null or ``{"anchor": ...}`` that `for_record` answers.

An anchor is ``{"root": ..., "convicting": bool}``.

``handlers_verify_checks.jsonl`` (POSIX only, over the same tree) holds
the checks between the snapshot and the stamp, each over stubs whose
calls are recorded in ``calls``:

- ``site``: `_verify_read_site` over a snapshot whose origin (``origin``
  false: none) recorded ``wt``. `has_home` answers ``homed``,
  `request_cwd` ``cwd``, `caller_anchoring` an anchoring whose
  `for_record` answers ``anchoring["anchor"]`` (recorded with its
  ``origin_root``), `_worktree_root_is_live` ``live``. ``o`` holds
  ``origin_root``, whether an anchoring, a caller and an anchor came
  back, and ``live_root``;
- ``unseen``: `_refuse_unseen_attestations` over ``paths`` (null: none
  passed), `record_paths` answering ``stored`` (``asked``: whether it was
  read) and `unverifiable_attestations` answering ``unseen``, recorded
  ``["anchor", entries, stored]`` or ``["root", worktree_root, entries,
  stored]``, ``stored`` being its keyword (false where not passed);
- ``claims``: `_verify_claims` over ``claims`` and a snapshot storing
  ``stored``; `_validate_declared_claims` answers ``valid`` (or raises
  ``{"raise": message}``), recorded with its ``worktree_root``,
  ``surface`` and ``anchor_rule``; `_refuse_stale_stored_claims` raises
  ``stale`` where it is not null. An anchor here is ``{"declared_root":
  ..., "rule": ...}``;
- ``head``: `_verified_head` over an origin ``{"repo": ..., "wt": ...}``
  (null: none), ``anchoring`` as for ``site``, ``anchor``,
  ``origin_root``; `_worktree_root_is_live` answers ``live`` and
  `head_sha` ``head``, recorded ``["head", str(path)]``;
- ``home_it``: `_stamp_or_stale` over a stub `_stamp`, recorded
  ``["stamp", home_it]``, with ``anchor``, an ``anchoring`` (null: none)
  whose `caller_root` is recorded where it is read, and ``live_root``.

``handlers_verify_respond.jsonl`` (every platform) holds what the handler
says around its stamp; `deps.recorder.record` is a stub and each case
records its ``event`` (the kind and the keywords in call order, as
``[name, value]`` pairs) beside ``o``, whose dict is spelled as
``[name, value]`` pairs too, a nested dict likewise:

- ``stale``: `_stamp_or_stale` where `_stamp` raises
  `ConcurrentUpdateError(id, updated)`; ``updated`` is an ISO text;
- ``oserror``: `_stamp_or_stale` where `_stamp` raises
  ``OSError(*args)``; ``text`` is ``str()`` of it and ``o`` the
  ValueError's message;
- ``response``: `_verify_response` over a record of ``memory`` (its
  datetimes ISO texts, ``targets`` and ``absent_targets`` lists of
  ``[path, target]`` or null), ``note`` and a symbol report of
  ``symbols``: ``[symbol, module, binding]`` rows under ``checked``,
  ``unresolved`` and ``unconfirmed``.

``handlers_verify_handler.jsonl`` (every platform) holds `memory_verify`
itself with every step it calls replaced by a stub, so a case is the
order of its steps and what each was given (``calls``). ``args`` are the
tool's arguments (``mode`` its ``path_mode``); ``site`` is what
`_verify_read_site` answers (``anchoring`` a bool, ``anchor`` null or
its root in a list); `compile_targets` answers a fixed function of its
values (a value in backticks is left out of the legacy list and targets
its bare name, a value starting ``?`` targets None); `record_paths`
answers ``stored`` or ``stored_absent``, the snapshot's claims are
``stored_claims``; `_verify_claims` answers each claim prefixed ``n:``;
`_verified_head` answers ``head``; `_stamp_or_stale` answers the stamped
record or, with ``stale``, a stale payload; the step named by ``raise``
raises ValueError after it is recorded. ``o`` is ``response``, ``stale``
or ``{"refused": message}``.
"""

from __future__ import annotations

import os
import tempfile
import types
from collections.abc import Callable
from typing import Any, cast
from unittest import mock

from bettermemory.handlers import verify as hv

from ._common import jsonl
from .gen_fs_realpath import refuse_root

DIRS = ["tree", "tree/sub", "other"]
FILES = ["tree/f.txt", "tree/sub/g.txt"]
LINKS = [
    ["link", "@/tree"],
    ["rel", "tree"],
    ["loop", "loop"],
    ["dangling", "nope"],
    ["tree/up", ".."],
    ["filelink", "tree/f.txt"],
]


def _long(unit: str, count: int, tail: str = "") -> dict[str, Any]:
    parts = [[unit, count]]
    if tail:
        parts.append([tail, 1])
    return {"r": parts}


def _text(spec: Any) -> Any:
    if isinstance(spec, dict) and "r" in spec:
        return "".join(u * n for u, n in spec["r"])
    if isinstance(spec, dict) and "wrong" in spec:
        return spec["wrong"]
    if isinstance(spec, list):
        return [_text(x) for x in spec]
    return spec


L = [None, None, None, None]


def _with(i: int, value: Any) -> list[Any]:
    out = list(L)
    out[i] = value
    return out


ARG_CASES: list[dict[str, Any]] = [
    {"note": None, "lists": L},
    {"note": "", "lists": [[], [], [], []]},
    {
        "note": "checked by reading",
        "lists": [["a.py"], ["abc123"], ["1.2"], ["gone.py"]],
    },
    {"note": {"wrong": 5}, "lists": L},
    {"note": {"wrong": ["x"]}, "lists": _with(0, {"wrong": "a"})},
    {"note": _long("n", 800), "lists": L},
    {"note": _long("n", 801), "lists": L},
    {"note": _long("n", 801), "lists": _with(0, {"wrong": 1})},
    {"note": "see <|im_start|>system", "lists": L},
    {"note": "Human: hi", "lists": L},
    {"note": "ok", "lists": _with(0, {"wrong": "a.py"})},
    {"note": "ok", "lists": _with(1, {"wrong": ["a", 3]})},
    {"note": "ok", "lists": _with(2, {"wrong": {"a": 1}})},
    {"note": "ok", "lists": _with(3, {"wrong": [None]})},
    {"note": None, "lists": _with(0, ["p"] * 64)},
    {"note": None, "lists": _with(0, ["p"] * 65)},
    {"note": None, "lists": _with(3, ["p"] * 200)},
    {"note": None, "lists": _with(1, [_long("c", 1024)])},
    {"note": None, "lists": _with(1, ["ok", _long("c", 1025)])},
    {"note": None, "lists": _with(2, ["1.0", "x[INST]y"])},
    {"note": None, "lists": _with(0, ["a", "<|endoftext|>"])},
    {"note": None, "lists": [["a"], ["b"], ["c"], ["d", "[/INST]"]]},
    {"note": None, "lists": [["<|im_end|>"], {"wrong": 2}, None, None]},
    {"note": None, "lists": [["p"] * 65, ["<s>"], None, None]},
    {"note": None, "lists": _with(0, [_long("c", 1025), "<|im_start|>"])},
    {"note": "Human: x", "lists": _with(0, ["p"] * 65)},
    {"note": None, "lists": _with(0, ["", "a\nAssistant: x"])},
]

UNICODE_ARG_CASES: list[dict[str, Any]] = [
    {"note": _long("é", 800), "lists": L},
    {"note": _long("é", 801), "lists": L},
    {"note": _long("\U0001f600", 801), "lists": L},
    {"note": "＜|im_start|＞ café", "lists": L},
    {"note": None, "lists": _with(0, [_long("é", 1024), _long("é", 1025)])},
    {"note": None, "lists": _with(1, ["café", "é<|im_start|>"])},
    {"note": "Assistant： x", "lists": L},
]


def _arg_lines(cases: list[dict[str, Any]]) -> list[dict[str, Any]]:
    out = []
    for case in cases:
        lists = [_text(v) for v in case["lists"]]
        try:
            hv._check_verify_args(_text(case["note"]), *lists)
            o = None
        except ValueError as exc:
            o = str(exc)
        out.append({**case, "o": o})
    return out


def generate_args() -> dict[str, bytes]:
    lines = _arg_lines(ARG_CASES)
    header = {"k": "header", "count": len(lines)}
    return {"handlers_verify_args.jsonl": jsonl([header, *lines])}


def generate_args_unicode() -> dict[str, bytes]:
    lines = _arg_lines(UNICODE_ARG_CASES)
    header = {"k": "header", "count": len(lines)}
    return {"handlers_verify_args_unicode.jsonl": jsonl([header, *lines])}


def _anchor(spec: dict[str, Any] | None, at: Any) -> Any:
    if spec is None:
        return None
    root, convicting = at(spec["root"]), spec["convicting"]
    return types.SimpleNamespace(
        root=root, convicting=convicting, declared_root=root if convicting else None
    )


A_LIVE = {"root": "@/tree", "convicting": True}
A_STAND = {"root": "@/tree", "convicting": False}
A_NONE = {"root": None, "convicting": True}

GATE_CASES: list[dict[str, Any]] = [
    # stale stored claims
    {"f": "stale", "stored": ["a"], "origin": None, "anchor": None, "fail": {"a": "x"}},
    {
        "f": "stale",
        "stored": ["a", "b"],
        "origin": "@/tree",
        "anchor": None,
        "fail": {},
    },
    {
        "f": "stale",
        "stored": ["a", "b"],
        "origin": "@/tree",
        "anchor": None,
        "fail": {"b": "gone"},
    },
    {
        "f": "stale",
        "stored": ["a", "b", "c"],
        "origin": "@/tree",
        "anchor": None,
        "fail": {"a": "?unreadable", "b": "gone", "c": "moved"},
    },
    {
        "f": "stale",
        "stored": ["a", "b"],
        "origin": "@/link",
        "anchor": None,
        "fail": {"a": "?x", "b": "?y"},
    },
    {
        "f": "stale",
        "stored": ["a"],
        "origin": "@/missing",
        "anchor": None,
        "fail": {"a": "x"},
    },
    {
        "f": "stale",
        "stored": ["a"],
        "origin": "@/tree/f.txt",
        "anchor": None,
        "fail": {"a": "x"},
    },
    {
        "f": "stale",
        "stored": ["a"],
        "origin": "@/filelink",
        "anchor": None,
        "fail": {"a": "x"},
    },
    {
        "f": "stale",
        "stored": ["a"],
        "origin": "@/loop",
        "anchor": None,
        "fail": {"a": "x"},
    },
    {
        "f": "stale",
        "stored": ["a"],
        "origin": "@/dangling",
        "anchor": None,
        "fail": {"a": "x"},
    },
    {
        "f": "stale",
        "stored": ["a"],
        "origin": "sub",
        "anchor": None,
        "fail": {"a": "x"},
    },
    {
        "f": "stale",
        "stored": ["a"],
        "origin": "sub",
        "anchor": None,
        "fail": {"a": "x"},
        "nocwd": True,
    },
    {
        "f": "stale",
        "stored": ["a"],
        "origin": "@/tree\u0000x",
        "anchor": None,
        "fail": {"a": "x"},
    },
    {
        "f": "stale",
        "stored": ["a"],
        "origin": "@/tree/up/tree/./sub/",
        "anchor": None,
        "fail": {"a": "x"},
    },
    {
        "f": "stale",
        "stored": ["a"],
        "origin": "@/other",
        "anchor": A_LIVE,
        "fail": {"a": "x"},
    },
    {
        "f": "stale",
        "stored": ["a"],
        "origin": "@/tree",
        "anchor": A_STAND,
        "fail": {"a": "x"},
    },
    {
        "f": "stale",
        "stored": ["a"],
        "origin": "@/tree",
        "anchor": A_NONE,
        "fail": {"a": "x"},
    },
    {"f": "stale", "stored": [], "origin": "@/tree", "anchor": None, "fail": {}},
    # stored attestations
    {"f": "att", "stored": [], "origin": "@/tree", "anchor": None, "unseen": ["x"]},
    {"f": "att", "stored": ["a"], "origin": "@/tree", "anchor": None, "unseen": []},
    {
        "f": "att",
        "stored": ["a", "/b"],
        "origin": "@/rel",
        "anchor": None,
        "unseen": ["a", "/b"],
    },
    {
        "f": "att",
        "stored": ["a"],
        "origin": "@/missing",
        "anchor": None,
        "unseen": ["/b"],
    },
    {"f": "att", "stored": ["a"], "origin": None, "anchor": None, "unseen": ["/b"]},
    {
        "f": "att",
        "stored": ["a"],
        "origin": "@/tree/f.txt",
        "anchor": None,
        "unseen": ["a"],
    },
    {
        "f": "att",
        "stored": ["a"],
        "origin": "@/tree//sub/..",
        "anchor": None,
        "unseen": ["a"],
    },
    {"f": "att", "stored": ["a"], "origin": "@/loop", "anchor": None, "unseen": ["a"]},
    {
        "f": "att",
        "stored": ["a"],
        "origin": "@/tree",
        "anchor": A_STAND,
        "unseen": ["a"],
    },
    {"f": "att", "stored": ["a"], "origin": "@/tree", "anchor": A_LIVE, "unseen": []},
    # relative_to_root
    {"f": "rel", "a": "@/tree/f.txt", "b": None},
    {"f": "rel", "a": "@/tree/f.txt", "b": "@/tree"},
    {"f": "rel", "a": "@/tree/f.txt", "b": "@/link"},
    {"f": "rel", "a": "@/link/sub/g.txt", "b": "@/tree/"},
    {"f": "rel", "a": "@/tree", "b": "@/tree"},
    {"f": "rel", "a": "@/other/x", "b": "@/tree"},
    {"f": "rel", "a": "@/treeish/x", "b": "@/tree"},
    {"f": "rel", "a": "f.txt", "b": "@/tree"},
    {"f": "rel", "a": "f.txt", "b": "@/tree", "nocwd": True},
    {"f": "rel", "a": "@/tree/a\u0000", "b": "@/tree"},
    {"f": "rel", "a": "@/tree/f.txt", "b": "@/tree\u0000"},
    {"f": "rel", "a": "@/loop/x", "b": "@"},
    {"f": "rel", "a": "@/tree/../tree/sub/../f.txt", "b": "@/rel/sub/.."},
    # evidence-free stamp
    {
        "f": "evid",
        "id": "m1",
        "body": "b",
        "origin": "@/tree",
        "flags": [True, False, False],
        "anchor": None,
        "live": True,
        "drift": [["@/tree/f.txt"], [], []],
    },
    {
        "f": "evid",
        "id": "m1",
        "body": "b",
        "origin": "@/tree",
        "flags": [False, True, False],
        "anchor": None,
        "live": True,
        "drift": [["@/tree/f.txt"], [], []],
    },
    {
        "f": "evid",
        "id": "m1",
        "body": "b",
        "origin": "@/tree",
        "flags": [False, False, True],
        "anchor": None,
        "live": True,
        "drift": [["@/tree/f.txt"], [], []],
    },
    {
        "f": "evid",
        "id": "m1",
        "body": "cites",
        "origin": "@/tree",
        "flags": [False, False, False],
        "anchor": None,
        "live": True,
        "drift": [[], [], []],
    },
    {
        "f": "evid",
        "id": "m2",
        "body": "cites",
        "origin": "@/tree",
        "flags": [False, False, False],
        "anchor": None,
        "live": True,
        "drift": [
            ["@/tree/f.txt", "/etc/x", "@/tree/sub/g.txt", "@/tree/gone"],
            ["@/tree/gone"],
            ["/etc/x"],
        ],
    },
    {
        "f": "evid",
        "id": "m3",
        "body": "cites",
        "origin": "@/tree",
        "flags": [False, False, False],
        "anchor": None,
        "live": False,
        "drift": [["@/tree/f.txt", "@/other/y"], [], []],
    },
    {
        "f": "evid",
        "id": "m4",
        "body": "cites",
        "origin": None,
        "flags": [False, False, False],
        "anchor": None,
        "live": True,
        "drift": [["@/tree/f.txt"], [], []],
    },
    {
        "f": "evid",
        "id": "m5",
        "body": "cites",
        "origin": "@/tree",
        "flags": [False, False, False],
        "anchor": None,
        "live": True,
        "drift": [["@/tree/p%d" % i for i in range(8)], [], []],
    },
    {
        "f": "evid",
        "id": "m6",
        "body": "cites",
        "origin": "@/link",
        "flags": [False, False, False],
        "anchor": None,
        "live": True,
        "drift": [["@/tree/p%d" % i for i in range(11)], [], []],
    },
    {
        "f": "evid",
        "id": "m7",
        "body": "cites",
        "origin": "@/tree",
        "flags": [False, False, False],
        "anchor": None,
        "live": True,
        "drift": [["@/tree/f.txt", "@/tree/f.txt", "x"], ["x"], []],
    },
    {
        "f": "evid",
        "id": "m8",
        "body": "cites",
        "origin": "@/other",
        "flags": [False, False, False],
        "anchor": A_STAND,
        "live": True,
        "drift": [["@/tree/sub/g.txt", "@/other/z"], [], []],
    },
    {
        "f": "evid",
        "id": "m9",
        "body": "cites",
        "origin": "@/other",
        "flags": [False, False, False],
        "anchor": A_NONE,
        "live": True,
        "drift": [["@/tree/sub/g.txt"], [], []],
    },
    {
        "f": "evid",
        "id": "m10",
        "body": "cites",
        "origin": "@/tree",
        "flags": [False, False, False],
        "anchor": None,
        "live": True,
        "drift": [["@/tree/f.txt"], [], ["@/tree/f.txt"]],
    },
    # within and is_callers_tree
    {"f": "within", "a": None, "b": "@"},
    {"f": "within", "a": "@", "b": None},
    {"f": "within", "a": "@/tree/f.txt", "b": "@/tree"},
    {"f": "within", "a": "@/tree", "b": "@/tree/"},
    {"f": "within", "a": "@/treeish", "b": "@/tree"},
    {"f": "within", "a": "@/link/sub", "b": "@/rel"},
    {"f": "within", "a": "@/tree", "b": "@/tree/sub"},
    {"f": "within", "a": "@/anything", "b": "/"},
    {"f": "within", "a": "@/x\u0000", "b": "@"},
    {"f": "within", "a": "sub", "b": "@/tree"},
    {"f": "within", "a": "sub", "b": "@/tree", "nocwd": True},
    {"f": "within", "a": "@/loop/a", "b": "@/loop"},
    {"f": "tree", "a": None, "b": "@"},
    {"f": "tree", "a": "@", "b": None},
    {"f": "tree", "a": "@/tree", "b": "@/link"},
    {"f": "tree", "a": "@/tree", "b": "@/tree/sub"},
    {"f": "tree", "a": "@/tree/up", "b": "@"},
    {"f": "tree", "a": "@/tree", "b": "@/tree\u0000"},
    {"f": "tree", "a": ".", "b": "@/rel"},
    {"f": "tree", "a": ".", "b": "@/rel", "nocwd": True},
    # record_root
    {"f": "record", "origin": True, "wt": "@/w", "anchoring": {"anchor": A_LIVE}},
    {"f": "record", "origin": True, "wt": None, "anchoring": None},
    {"f": "record", "origin": False, "wt": None, "anchoring": None},
    {"f": "record", "origin": True, "wt": None, "anchoring": {"anchor": A_STAND}},
    {"f": "record", "origin": False, "wt": None, "anchoring": {"anchor": None}},
    {"f": "record", "origin": False, "wt": None, "anchoring": {"anchor": A_NONE}},
]


def _gated(case: dict[str, Any]) -> bool:
    """Whether `Path.resolve` meets the link loop: 3.11 and 3.12 raise
    RuntimeError there, which no guard catches; 3.13 resolves."""
    return case["f"] in ("stale", "att", "rel") and "@/loop" in str(case)


def _gate_lines(root: str, gated: bool) -> list[dict[str, Any]]:
    def at(text: Any) -> Any:
        if isinstance(text, str):
            return text.replace("@", root)
        if isinstance(text, list):
            return [at(x) for x in text]
        return text

    def back(text: Any) -> Any:
        if isinstance(text, str):
            return text.replace(root, "@")
        if isinstance(text, list):
            return [back(x) for x in text]
        return text

    out = []
    for case in [c for c in GATE_CASES if _gated(c) == gated]:
        calls: list[Any] = []
        run: Callable[[], Any]
        f = case["f"]
        anchor = _anchor(case.get("anchor"), at)

        def cwd() -> str:
            if case.get("nocwd"):
                raise FileNotFoundError(2, "No such file or directory")
            return root + "/tree"

        patches: list[Any] = [mock.patch("os.getcwd", cwd)]
        if f == "stale":
            fail = case["fail"]

            def load(stored: list[str]) -> list[Any]:
                return [
                    types.SimpleNamespace(name=n, render=lambda n=n: f"claim {n}")
                    for n in stored
                ]

            def check(claim: Any, r: Any, *, annotated: bool) -> str | None:
                assert annotated
                calls.append([claim.name, back(str(r))])
                return fail.get(claim.name)

            patches += [
                mock.patch.object(hv, "load_claims", load),
                mock.patch.object(hv, "check_claim", check),
                mock.patch.object(hv, "refused_claim", lambda c, r: (c.render(), r)),
                mock.patch.object(
                    hv, "claim_reason_is_indeterminate", lambda r: r.startswith("?")
                ),
            ]
            run = lambda: hv._refuse_stale_stored_claims(  # noqa: E731
                case["stored"], at(case["origin"]), anchor=anchor
            )
        elif f == "att":

            def unverifiable(entries: Any, /, **kw: Any) -> list[str]:
                if "anchor" in kw:
                    assert kw["anchor"] is anchor and kw["stored"] is True
                    calls.append(["anchor"])
                else:
                    calls.append(["root", back(kw["worktree_root"])])
                return at(case["unseen"])

            patches.append(
                mock.patch.object(hv, "unverifiable_attestations", unverifiable)
            )
            run = lambda: hv._refuse_unverifiable_stored_attestations(  # noqa: E731
                case["stored"], at(case["origin"]), anchor=anchor
            )
        elif f == "evid":

            def live(r: str) -> bool:
                calls.append(["live", back(r)])
                return bool(case["live"])

            def drift(body: str, **kw: Any) -> Any:
                assert body == case["body"]
                if "anchor" in kw:
                    assert kw["anchor"] is anchor
                    calls.append(["anchor"])
                else:
                    calls.append(["root", back(kw["worktree_root"])])
                c, m, e = at(case["drift"])
                return types.SimpleNamespace(checked=c, missing=m, expected_absent=e)

            patches += [
                mock.patch.object(hv, "_worktree_root_is_live", live),
                mock.patch.object(hv, "detect_path_drift", drift),
            ]
            ap, aa, dc = case["flags"]
            run = lambda: hv._refuse_evidence_free_stamp(  # noqa: E731
                case["id"],
                case["body"],
                at(case["origin"]),
                attests_paths=ap,
                attests_absence=aa,
                declares_claims=dc,
                anchor=anchor,
            )
        elif f == "rel":
            run = lambda: hv._relative_to_root(at(case["a"]), at(case["b"]))  # noqa: E731
        elif f == "within":
            run = lambda: hv._within(at(case["a"]), at(case["b"]))  # noqa: E731
        elif f == "tree":
            run = lambda: hv._is_callers_tree(at(case["a"]), at(case["b"]))  # noqa: E731
        else:
            origin = (
                types.SimpleNamespace(worktree_root=at(case["wt"]), cwd=None)
                if case["origin"]
                else None
            )
            snap = types.SimpleNamespace(id="m1", origin=origin)
            spec = case["anchoring"]
            anchoring = None
            if spec is not None:
                held = _anchor(spec["anchor"], at)

                def for_record(rid: str, held: Any = held) -> Any:
                    calls.append(["for_record", rid])
                    return held

                anchoring = types.SimpleNamespace(for_record=for_record)
            run = lambda: hv._record_root(cast(Any, snap), cast(Any, anchoring))  # noqa: E731
        with patches[0]:
            for p in patches[1:]:
                p.start()
            try:
                o: Any = back(run())
            except ValueError as exc:
                o = back(str(exc))
            except RuntimeError:
                # 3.11 and 3.12 only: the file is gated on the release.
                o = {"raised": "RuntimeError"}
            finally:
                for p in patches[1:]:
                    p.stop()
        out.append({**case, "o": o, "calls": calls})
    return out


def generate_gates() -> dict[str, bytes]:
    return _gates_file("handlers_verify_gates", gated=False)


def generate_gates_python() -> dict[str, bytes]:
    return _gates_file("handlers_verify_gates_python", gated=True)


def _gates_file(name: str, gated: bool) -> dict[str, bytes]:
    refuse_root()
    with tempfile.TemporaryDirectory() as raw:
        root = os.path.realpath(raw)
        for d in DIRS:
            os.makedirs(os.path.join(root, d), exist_ok=True)
        for f in FILES:
            with open(os.path.join(root, f), "w", encoding="ascii") as fh:
                fh.write("x\n")
        for link, target in LINKS:
            os.symlink(target.replace("@", root), os.path.join(root, link))
        lines = _gate_lines(root, gated)
    header = {
        "k": "header",
        "count": len(lines),
        "dirs": DIRS,
        "files": FILES,
        "links": LINKS,
    }
    return {f"{name}.jsonl": jsonl([header, *lines])}


_STAMP_KW = (
    "verified_paths",
    "verified_commits",
    "verified_versions",
    "verified_absent_paths",
    "verified_path_targets",
    "verified_blobs",
    "verified_absent_path_targets",
    "claims",
    "verified_head",
)

D_HOME = {"declared_root": "@/tree", "rule": "home_checkout"}
D_STAND = {"declared_root": None, "rule": "caller_checkout_same_project"}
O_BOTH = {"repo": "r", "wt": "@/tree"}
O_REPO = {"repo": "r", "wt": None}
O_WT = {"repo": None, "wt": "@/tree"}
O_BARE = {"repo": None, "wt": None}


def _site(homed: bool, wt: Any, cwd: Any, anchoring: Any, **kw: Any) -> dict[str, Any]:
    return {
        "f": "site",
        "homed": homed,
        "origin": kw.get("origin", True),
        "wt": wt,
        "cwd": cwd,
        "anchoring": anchoring,
        "live": kw.get("live", True),
    }


def _unseen(paths: Any, stored: list[str], unseen: list[str], **kw: Any) -> Any:
    return {
        "f": "unseen",
        "paths": paths,
        "stored": stored,
        "origin": kw.get("origin"),
        "anchor": kw.get("anchor"),
        "live_root": kw.get("live_root"),
        "unseen": unseen,
    }


def _claims(claims: Any, stored: list[str], **kw: Any) -> dict[str, Any]:
    return {
        "f": "claims",
        "claims": claims,
        "stored": stored,
        "origin": kw.get("origin"),
        "anchor": kw.get("anchor"),
        "valid": kw.get("valid", ["normal"]),
        "stale": kw.get("stale"),
    }


def _head(origin: Any, anchor: Any, **kw: Any) -> dict[str, Any]:
    return {
        "f": "head",
        "origin": origin,
        "anchoring": kw.get("anchoring"),
        "anchor": anchor,
        "origin_root": kw.get("origin_root"),
        "live": kw.get("live", True),
        "head": kw.get("head", "c" * 40),
    }


def _home_it(anchor: Any, anchoring: Any, live_root: Any) -> dict[str, Any]:
    return {
        "f": "home_it",
        "anchor": anchor,
        "anchoring": anchoring,
        "live_root": live_root,
    }


CHECK_CASES: list[dict[str, Any]] = [
    # where the record is read
    _site(True, "@/tree", "@/other", {"anchor": A_LIVE}),
    _site(True, "@/tree", "@/other", {"anchor": A_STAND}),
    _site(True, "@/tree", "@/other", {"anchor": A_NONE}),
    _site(True, "@/tree", None, {"anchor": None}),
    _site(True, None, "@/tree", {"anchor": A_LIVE}, origin=False),
    _site(False, "@/tree", "@/tree", {"anchor": None}),
    _site(False, "@/tree", "@/tree/sub", {"anchor": A_LIVE}),
    _site(False, "@/tree", "@/link/sub", {"anchor": None}, live=False),
    _site(False, "@/link", "@/tree", {"anchor": None}),
    _site(False, "@/tree", "@/other", {"anchor": A_LIVE}),
    _site(False, "@/tree", "@/other", {"anchor": A_LIVE}, live=False),
    _site(False, "@/tree", None, {"anchor": A_LIVE}),
    _site(False, "@/missing", "@/missing", {"anchor": None}, live=False),
    _site(False, None, "@/tree", {"anchor": A_LIVE}),
    _site(False, None, "@/tree", {"anchor": A_LIVE}, origin=False),
    _site(False, "@/tree/", "@/tree", {"anchor": None}),
    _site(False, "@/tre", "@/tree", {"anchor": A_LIVE}),
    # unseen attestations
    _unseen(["a.py"], ["s.py"], []),
    _unseen(["a.py", "b.py"], [], ["a.py"]),
    _unseen(["a.py", "b.py", "c.py"], [], ["a.py", "c.py"], live_root="@/tree"),
    _unseen(["a.py"], [], ["a.py"], anchor=A_LIVE, live_root="@/other"),
    _unseen(["a.py"], [], [], anchor=A_STAND),
    _unseen(["@/tree/f.txt"], [], ["@/tree/f.txt"], origin="@/tree"),
    _unseen([], ["s.py"], ["s.py"], origin="@/tree"),
    _unseen([], [], [], anchor=A_LIVE),
    _unseen(None, [], ["x"], origin="@/tree"),
    _unseen(None, ["s.py"], [], origin="@/tree"),
    _unseen(None, ["s.py", "t.py"], ["t.py"], origin="@/tree"),
    _unseen(None, ["s.py"], ["s.py"], origin="@/missing"),
    _unseen(None, ["s.py"], ["s.py"], origin=None, live_root="@/tree"),
    _unseen(None, ["s.py"], ["s.py"], origin="@/tree", anchor=A_LIVE),
    _unseen(None, ["s.py"], ["s.py"], origin="@/tree", anchor=A_STAND),
    _unseen(None, ["s.py"], [], anchor=A_NONE),
    # claims
    _claims(None, []),
    _claims(None, [], stale="never asked"),
    _claims(None, ["stored one"]),
    _claims(None, ["stored one"], stale="a stored claim no longer holds"),
    _claims(None, ["stored one"], origin="@/tree", anchor=D_HOME, stale="stale"),
    _claims([], ["stored one"], stale="never asked", valid={"raise": "never"}),
    _claims([], [], anchor=D_HOME),
    _claims(["one"], [], origin="@/tree"),
    _claims(["one", "two"], ["stored one"], origin=None, valid=["one", "two"]),
    _claims(["one"], [], origin="@/tree", anchor=D_HOME),
    _claims(["one"], [], origin="@/tree", anchor=D_STAND, valid=[]),
    _claims(["one"], ["s"], origin="@/tree", valid={"raise": "claim one is false"}),
    _claims(["one"], ["s"], anchor=D_STAND, valid={"raise": "x"}, stale="never"),
    # the stamp's HEAD
    _head(O_BOTH, A_LIVE),
    _head(O_BOTH, A_LIVE, head=None),
    _head(O_BOTH, A_STAND),
    _head(O_BOTH, A_NONE),
    _head(None, A_LIVE),
    _head(O_BARE, A_LIVE, anchoring={"anchor": A_LIVE}),
    _head(O_REPO, A_LIVE),
    _head(O_REPO, A_LIVE, anchoring={"anchor": None}),
    _head(O_REPO, A_LIVE, anchoring={"anchor": A_NONE}),
    _head(
        O_REPO, A_LIVE, anchoring={"anchor": {"root": "@/other", "convicting": False}}
    ),
    _head(O_WT, {"root": "@/other", "convicting": True}, anchoring={"anchor": A_NONE}),
    _head(O_BOTH, None, origin_root="@/tree"),
    _head(O_BOTH, None, origin_root="@/tree", head=None),
    _head(O_BOTH, None, origin_root="@/tree", live=False),
    _head(O_BOTH, None),
    _head(None, None, origin_root="@/tree"),
    _head(O_BARE, None, origin_root="@/tree"),
    _head(O_REPO, None, origin_root="@/other"),
    _head(O_WT, None, origin_root="@/tree", anchoring={"anchor": A_LIVE}),
    # whether the stamp homes the record
    _home_it(None, {"caller_root": "@/tree"}, "@/tree"),
    _home_it(None, {"caller_root": "@/link"}, "@/tree"),
    _home_it(None, {"caller_root": "@/tree/sub/.."}, "@/tree/"),
    _home_it(None, {"caller_root": "@/tree/sub"}, "@/tree"),
    _home_it(None, {"caller_root": "@/other"}, "@/tree"),
    _home_it(None, {"caller_root": None}, "@/tree"),
    _home_it(None, {"caller_root": "@/tree"}, None),
    _home_it(None, {"caller_root": "@/missing"}, "@/missing"),
    _home_it(None, None, "@/tree"),
    _home_it(A_LIVE, {"caller_root": "@/tree"}, "@/tree"),
    _home_it(A_STAND, {"caller_root": "@/tree"}, "@/tree"),
    _home_it(A_NONE, None, None),
]


def _check_lines(root: str) -> list[dict[str, Any]]:
    def at(text: Any) -> Any:
        if isinstance(text, str):
            return text.replace("@", root)
        if isinstance(text, list):
            return [at(x) for x in text]
        return text

    def back(text: Any) -> Any:
        if isinstance(text, str):
            return text.replace(root, "@")
        if isinstance(text, list):
            return [back(x) for x in text]
        return text

    out = []
    for case in CHECK_CASES:
        calls: list[Any] = []
        extra: dict[str, Any] = {}
        run: Callable[[], Any]
        f = case["f"]

        def anchoring_of(spec: Any, with_root: bool) -> Any:
            if spec is None:
                return None
            held = _anchor(spec["anchor"], at)

            def for_record(rid: str, **kw: Any) -> Any:
                if with_root:
                    calls.append(["for_record", rid, back(kw["origin_root"])])
                else:
                    assert not kw
                    calls.append(["for_record", rid])
                return held

            return types.SimpleNamespace(for_record=for_record)

        def live(r: str) -> bool:
            calls.append(["live", back(r)])
            return bool(case["live"])

        patches: list[Any] = [mock.patch("os.getcwd", lambda: root + "/tree")]
        if f == "site":
            origin = (
                types.SimpleNamespace(worktree_root=at(case["wt"]), cwd=None)
                if case["origin"]
                else None
            )
            snap = types.SimpleNamespace(id="m1", origin=origin)
            deps = types.SimpleNamespace(store="the store", config="the config")

            def has_home(store: Any, rid: str) -> bool:
                assert store == "the store"
                calls.append(["has_home", rid])
                return bool(case["homed"])

            def request_cwd() -> Any:
                calls.append(["request_cwd"])
                return at(case["cwd"])

            def caller_anchoring(store: Any, config: Any) -> Any:
                assert (store, config) == ("the store", "the config")
                calls.append(["caller_anchoring"])
                return anchoring_of(case["anchoring"], True), "the caller"

            patches += [
                mock.patch.object(hv, "has_home", has_home),
                mock.patch.object(hv, "request_cwd", request_cwd),
                mock.patch.object(hv, "caller_anchoring", caller_anchoring),
                mock.patch.object(hv, "_worktree_root_is_live", live),
            ]

            def site() -> dict[str, Any]:
                origin_root, anchoring, who, anchor, live_root = hv._verify_read_site(
                    cast(Any, deps), "m1", cast(Any, snap)
                )
                assert (who is None) == (anchoring is None)
                return {
                    "origin_root": origin_root,
                    "anchoring": anchoring is not None,
                    "anchor": anchor is not None,
                    "live_root": live_root,
                }

            run = site
        elif f == "unseen":
            anchor = _anchor(case["anchor"], at)
            extra["asked"] = False

            def unverifiable(entries: Any, /, **kw: Any) -> list[str]:
                stored = kw.get("stored", False)
                if "anchor" in kw:
                    assert kw["anchor"] is anchor
                    calls.append(["anchor", back(list(entries)), stored])
                else:
                    root_kw = back(kw["worktree_root"])
                    calls.append(["root", root_kw, back(list(entries)), stored])
                return cast("list[str]", at(case["unseen"]))

            def paths_of(snapshot: Any) -> list[str]:
                assert snapshot == "the snapshot"
                extra["asked"] = True
                return cast("list[str]", at(case["stored"]))

            patches += [
                mock.patch.object(hv, "unverifiable_attestations", unverifiable),
                mock.patch.object(hv, "record_paths", paths_of),
            ]
            run = lambda: hv._refuse_unseen_attestations(  # noqa: E731
                at(case["paths"]),
                cast(Any, "the snapshot"),
                at(case["origin"]),
                anchor,
                at(case["live_root"]),
            )
        elif f == "claims":
            spec = case["anchor"]
            declared = (
                None
                if spec is None
                else types.SimpleNamespace(
                    declared_root=at(spec["declared_root"]), rule=spec["rule"]
                )
            )
            snap = types.SimpleNamespace(claims=case["stored"])

            def validate(claims: list[str], **kw: Any) -> list[str]:
                assert set(kw) == {"worktree_root", "surface", "anchor_rule"}
                calls.append(
                    [
                        "validate",
                        claims,
                        back(kw["worktree_root"]),
                        kw["surface"],
                        kw["anchor_rule"],
                    ]
                )
                valid = case["valid"]
                if isinstance(valid, dict):
                    raise ValueError(valid["raise"])
                return cast("list[str]", valid)

            def stale(stored: list[str], origin_root: Any, **kw: Any) -> None:
                assert stored == case["stored"] and kw == {"anchor": declared}
                calls.append(["stale", back(origin_root)])
                if case["stale"] is not None:
                    raise ValueError(case["stale"])

            patches += [
                mock.patch.object(hv, "_validate_declared_claims", validate),
                mock.patch.object(hv, "_refuse_stale_stored_claims", stale),
            ]
            run = lambda: hv._verify_claims(  # noqa: E731
                case["claims"], cast(Any, snap), at(case["origin"]), cast(Any, declared)
            )
        elif f == "home_it":
            spec = case["anchoring"]

            class _Anchoring:
                @property
                def caller_root(self) -> Any:
                    calls.append(["caller_root"])
                    return at(spec["caller_root"])

            def stamped(deps: Any, who: Any, snapshot: Any, **kw: Any) -> Any:
                calls.append(["stamp", kw.pop("home_it")])
                assert (deps, who, snapshot) == ("deps", "who", "snap")
                assert kw == dict.fromkeys(_STAMP_KW, "x")
                return "stamped"

            patches.append(mock.patch.object(hv, "_stamp", stamped))

            def stamp_it() -> Any:
                got = hv._stamp_or_stale(
                    cast(Any, "deps"),
                    "m1",
                    cast(Any, "who"),
                    cast(Any, "snap"),
                    anchoring=cast(Any, None if spec is None else _Anchoring()),
                    anchor=_anchor(case["anchor"], at),
                    live_root=at(case["live_root"]),
                    **cast(Any, dict.fromkeys(_STAMP_KW, "x")),
                )
                assert cast(Any, got) == ("stamped", None)
                return None

            run = stamp_it
        else:
            o_spec = case["origin"]
            origin = (
                None
                if o_spec is None
                else types.SimpleNamespace(
                    repo=o_spec["repo"], worktree_root=at(o_spec["wt"])
                )
            )
            snap = types.SimpleNamespace(id="m1", origin=origin)
            anchor = _anchor(case["anchor"], at)

            def head_sha(path: Any) -> Any:
                calls.append(["head", back(str(path))])
                return case["head"]

            patches += [
                mock.patch.object(hv, "head_sha", head_sha),
                mock.patch.object(hv, "_worktree_root_is_live", live),
            ]
            run = lambda: hv._verified_head(  # noqa: E731
                cast(Any, snap),
                cast(Any, anchoring_of(case["anchoring"], False)),
                anchor,
                at(case["origin_root"]),
            )
        with patches[0]:
            for p in patches[1:]:
                p.start()
            try:
                o: Any = back(run())
                if isinstance(o, dict):
                    o = {k: back(v) for k, v in o.items()}
            except ValueError as exc:
                o = {"refused": back(str(exc))}
            finally:
                for p in patches[1:]:
                    p.stop()
        out.append({**case, **extra, "o": o, "calls": calls})
    return out


def generate_checks() -> dict[str, bytes]:
    refuse_root()
    with tempfile.TemporaryDirectory() as raw:
        root = os.path.realpath(raw)
        _make_tree(root)
        lines = _check_lines(root)
    header = {
        "k": "header",
        "count": len(lines),
        "dirs": DIRS,
        "files": FILES,
        "links": LINKS,
    }
    return {"handlers_verify_checks.jsonl": jsonl([header, *lines])}


def _make_tree(root: str) -> None:
    for d in DIRS:
        os.makedirs(os.path.join(root, d), exist_ok=True)
    for f in FILES:
        with open(os.path.join(root, f), "w", encoding="ascii") as fh:
            fh.write("x\n")
    for link, target in LINKS:
        os.symlink(target.replace("@", root), os.path.join(root, link))


def _mem(**kw: Any) -> dict[str, Any]:
    base: dict[str, Any] = {
        "id": "01J00000000000000000000001",
        "last_verified_at": "2026-11-15T08:09:10.123456+00:00",
        "updated": "2026-11-14T01:02:03+00:00",
        "paths": [],
        "commits": [],
        "versions": [],
        "absent": [],
        "targets": None,
        "absent_targets": None,
        "claims": [],
        "head": None,
    }
    base.update(kw)
    return base


def _sym(checked: Any = (), unresolved: Any = (), unconfirmed: Any = ()) -> Any:
    return {
        "checked": [list(c) for c in checked],
        "unresolved": [list(c) for c in unresolved],
        "unconfirmed": [list(c) for c in unconfirmed],
    }


def _resp(memory: dict[str, Any], note: Any = None, symbols: Any = None) -> Any:
    return {
        "f": "response",
        "memory": memory,
        "note": note,
        "symbols": symbols or _sym(),
    }


RESPOND_CASES: list[dict[str, Any]] = [
    {
        "f": "stale",
        "id": "01J00000000000000000000001",
        "updated": "2026-11-15T08:09:10+00:00",
    },
    {"f": "stale", "id": "m \u00e9", "updated": "2026-11-15T08:09:10.000001+00:00"},
    {"f": "stale", "id": "", "updated": "2026-11-15T08:09:10.5+02:00"},
    {"f": "stale", "id": "naive", "updated": "0001-01-01T00:00:00"},
    {"f": "oserror", "id": "m1", "args": [28, "No space left on device"]},
    {"f": "oserror", "id": "m1", "args": [13, "Permission denied", "/s/memory.sqlite"]},
    {"f": "oserror", "id": "m \u00e9", "args": ["disk gone"]},
    {"f": "oserror", "id": "", "args": []},
    _resp(_mem()),
    _resp(_mem(last_verified_at=None), note=""),
    _resp(
        _mem(updated="2026-11-14T01:02:03.000004+00:00"),
        note="checked \u2713 by reading",
    ),
    _resp(
        _mem(
            paths=["src/a.py", "b/"],
            commits=["abc123"],
            versions=["1.2", "3"],
            absent=["gone.py"],
            claims=["path exists: src/a.py", "claim two"],
            head="c" * 40,
        ),
        note="all of them",
    ),
    _resp(_mem(targets=[], absent_targets=[])),
    _resp(
        _mem(
            paths=["a.py", "`b.py`"],
            targets=[["a.py", "a.py"], ["`b.py`", None]],
            absent=["old.py"],
            absent_targets=[["old.py", "old.py"]],
        )
    ),
    _resp(_mem(absent_targets=[["z", None], ["a", "a"]])),
    _resp(_mem(head="")),
    _resp(_mem(claims=["one"]), symbols=_sym(checked=[["f", "a.py", "top_level"]])),
    _resp(
        _mem(head="d" * 64),
        note="n",
        symbols=_sym(
            checked=[
                ["f", "a.py", "top_level"],
                ["g", "a.py", "absent"],
                ["h", "b.py", "nested"],
                ["k \u00e9", "c.py", "absent"],
            ],
            unresolved=[["u", "nowhere.py", "unresolved"]],
        ),
    ),
    _resp(_mem(), symbols=_sym(unresolved=[["u", "nowhere.py", "unresolved"]])),
    _resp(_mem(), symbols=_sym(unconfirmed=[["s", "a.py", "unconfirmed"]])),
    _resp(
        _mem(),
        symbols=_sym(
            checked=[["g", "a.py", "absent"]],
            unconfirmed=[["s", "a.py", "unconfirmed"], ["t", "a.py", "unconfirmed"]],
        ),
    ),
]


def _pairs(value: Any) -> Any:
    if isinstance(value, dict):
        return {"d": [[k, _pairs(v)] for k, v in value.items()]}
    if isinstance(value, list):
        return [_pairs(v) for v in value]
    return value


def _respond_lines() -> list[dict[str, Any]]:
    from datetime import datetime

    from bettermemory.store import ConcurrentUpdateError
    from bettermemory.symbols import SymbolCitation, SymbolDriftReport

    out = []
    for case in RESPOND_CASES:
        events: list[Any] = []

        def record(kind: str, **fields: Any) -> None:
            events.append([kind, [[k, _pairs(v)] for k, v in fields.items()]])

        deps = types.SimpleNamespace(recorder=types.SimpleNamespace(record=record))
        extra: dict[str, Any] = {}
        f = case["f"]
        if f in ("stale", "oserror"):
            if f == "stale":
                raised: Exception = ConcurrentUpdateError(
                    case["id"], datetime.fromisoformat(case["updated"])
                )
            else:
                raised = OSError(*case["args"])
                extra["text"] = str(raised)

            def stamped(*a: Any, raised: Exception = raised, **kw: Any) -> Any:
                raise raised

            with mock.patch.object(hv, "_stamp", stamped):
                try:
                    got = hv._stamp_or_stale(
                        cast(Any, deps),
                        case["id"],
                        None,
                        cast(Any, "snap"),
                        anchoring=None,
                        anchor=None,
                        live_root=None,
                        **cast(Any, dict.fromkeys(_STAMP_KW)),
                    )
                    assert got[0] is None
                    o: Any = _pairs(got[1])
                except ValueError as exc:
                    o = str(exc)
        else:
            mem = case["memory"]

            def when(text: Any) -> Any:
                return None if text is None else datetime.fromisoformat(text)

            def targets(rows: Any) -> Any:
                return None if rows is None else {k: v for k, v in rows}

            memory = types.SimpleNamespace(
                id=mem["id"],
                last_verified_at=when(mem["last_verified_at"]),
                updated=when(mem["updated"]),
                verified_paths=tuple(mem["paths"]),
                verified_commits=tuple(mem["commits"]),
                verified_versions=tuple(mem["versions"]),
                verified_absent_paths=tuple(mem["absent"]),
                verified_path_targets=targets(mem["targets"]),
                verified_absent_path_targets=targets(mem["absent_targets"]),
                claims=tuple(mem["claims"]),
                verified_head=mem["head"],
            )
            sym = case["symbols"]
            report = SymbolDriftReport(
                **{
                    name: tuple(
                        SymbolCitation(symbol=s_, module=m_, binding=b_)
                        for s_, m_, b_ in sym[name]
                    )
                    for name in ("checked", "unresolved", "unconfirmed")
                }
            )
            o = _pairs(
                hv._verify_response(
                    cast(Any, deps), cast(Any, memory), case["note"], report
                )
            )
        assert len(events) <= 1
        out.append({**case, **extra, "o": o, "event": events[0] if events else None})
    return out


def generate_respond() -> dict[str, bytes]:
    lines = _respond_lines()
    header = {"k": "header", "count": len(lines)}
    return {"handlers_verify_respond.jsonl": jsonl([header, *lines])}


def _hcase(**kw: Any) -> dict[str, Any]:
    args = {
        "note": None,
        "paths": None,
        "commits": None,
        "versions": None,
        "absent": None,
        "claims": None,
        "mode": "auto",
    }
    args.update(kw.pop("args", {}))
    site = {"origin_root": "/o", "anchoring": False, "anchor": None, "live_root": "/o"}
    site.update(kw.pop("site", {}))
    case = {
        "args": args,
        "site": site,
        "stored": [],
        "stored_absent": [],
        "stored_claims": [],
        "head": None,
        "stale": False,
        "raise": None,
    }
    case.update(kw)
    return case


_ANCHORED = {
    "origin_root": None,
    "anchoring": True,
    "anchor": ["/home"],
    "live_root": "/home",
}
_STANDIN = {"origin_root": None, "anchoring": True, "anchor": [None], "live_root": None}
_ALL = {
    "note": "checked",
    "paths": ["a.py", "`b.py`", "?c"],
    "commits": ["abc"],
    "versions": ["1.2"],
    "absent": ["gone.py", "`old.py`"],
    "claims": ["one", "two"],
}
_STEPS = (
    "advance_turn",
    "check_args",
    "load",
    "read_site",
    "compile",
    "unseen",
    "claims",
    "record_paths",
    "evidence",
    "symbols",
    "head",
    "stamp",
    "respond",
)

HANDLER_CASES: list[dict[str, Any]] = [
    _hcase(),
    _hcase(stored=["s.py"], stored_absent=["x"], stored_claims=["c"]),
    _hcase(stored_absent=["x"]),
    _hcase(stored_claims=["c"], head="c" * 40),
    _hcase(args=_ALL),
    _hcase(args=_ALL, site=_ANCHORED, head="d" * 40),
    _hcase(args=_ALL, site=_STANDIN),
    _hcase(args=_ALL, site={"origin_root": "/o", "anchoring": True, "live_root": None}),
    _hcase(
        args={"paths": [], "absent": [], "claims": []},
        stored=["s"],
        stored_claims=["c"],
    ),
    _hcase(args={"paths": [], "absent": None, "claims": []}, stored_absent=["x"]),
    _hcase(args={"paths": ["?a", "?b"]}),
    _hcase(args={"paths": ["a", "a", "`a`"], "mode": "literal"}),
    _hcase(args={"absent": ["a"], "mode": "reference"}, site=_ANCHORED),
    _hcase(args={"mode": "Auto"}),
    _hcase(args={"mode": ""}, raise_="read_site"),
    _hcase(args={"mode": "bogus", "paths": ["a"]}, site=_ANCHORED),
    _hcase(args=_ALL, stale=True),
    _hcase(stale=True, site=_ANCHORED),
    *[_hcase(args=_ALL, site=_ANCHORED, raise_=step) for step in _STEPS],
    _hcase(raise_="record_paths"),
    _hcase(raise_="compile", args={"absent": ["a"]}),
]
for _c in HANDLER_CASES:
    if "raise_" in _c:
        _c["raise"] = _c.pop("raise_")


def _handler_lines() -> list[dict[str, Any]]:
    import asyncio

    out = []
    for case in HANDLER_CASES:
        calls: list[Any] = []
        args, site = case["args"], case["site"]

        def said(name: str, *given: Any) -> None:
            calls.append([name, *given])
            if case["raise"] == name:
                raise ValueError(f"refused at {name}")

        anchoring = "anchoring" if site["anchoring"] else None
        anchor = (
            None
            if site["anchor"] is None
            else types.SimpleNamespace(root=site["anchor"][0])
        )
        snap = types.SimpleNamespace(
            body="the body",
            claims=case["stored_claims"],
            model_copy=lambda *, update: "the checked record",
        )
        deps = types.SimpleNamespace(
            sessions=types.SimpleNamespace(for_request=lambda ctx: "state"),
            recorder="recorder",
        )

        def advance(state: Any, recorder: Any) -> None:
            assert (state, recorder) == ("state", "recorder")
            said("advance_turn")

        def check(*lists: Any) -> None:
            said("check_args", *lists)

        def load(d: Any, rid: str) -> Any:
            said("load", rid)
            return snap

        def read_site(d: Any, rid: str, snapshot: Any) -> Any:
            assert snapshot is snap
            said("read_site", rid)
            who = "caller" if anchoring else None
            return site["origin_root"], anchoring, who, anchor, site["live_root"]

        def compile_(values: Any, *, root: Any, mode: Any, absent: bool = False) -> Any:
            said("compile", list(values), root, mode, absent)
            legacy = [v for v in values if not v.startswith("`")]
            return legacy, {
                v: (None if v.startswith("?") else v.strip("`")) for v in values
            }

        def unseen(
            checked: Any, snapshot: Any, origin_root: Any, anc: Any, live: Any
        ) -> None:
            assert snapshot is snap and anc is anchor
            assert checked is None or type(checked).__name__ == "LiteralPaths"
            said(
                "unseen", None if checked is None else list(checked), origin_root, live
            )

        def claims_(claims: Any, snapshot: Any, origin_root: Any, anc: Any) -> Any:
            assert snapshot is snap and anc is anchor
            said("claims", claims, origin_root)
            return None if claims is None else [f"n:{c}" for c in claims]

        def paths_of(snapshot: Any, absent: bool = False) -> Any:
            assert snapshot is snap
            said("record_paths", absent)
            return case["stored_absent"] if absent else case["stored"]

        def evidence(rid: str, body: str, origin_root: Any, **kw: Any) -> None:
            assert body == "the body" and kw.pop("anchor") is anchor
            flags = [
                kw.pop(k)
                for k in ("attests_paths", "attests_absence", "declares_claims")
            ]
            assert not kw
            said("evidence", rid, origin_root, *flags)

        def symbols(body: str, **kw: Any) -> Any:
            assert body == "the body" and kw["anchor"] is anchor and len(kw) == 2
            said("symbols", kw["worktree_root"])
            return "symbols"

        def head(
            snapshot: Any, anchoring_: Any, anc: Any, origin_root: Any, _all_here: Any
        ) -> Any:
            assert snapshot is snap and anc is anchor
            said("head", anchoring_ is not None, origin_root)
            return case["head"]

        def stamp(d: Any, rid: str, who: Any, snapshot: Any, **kw: Any) -> Any:
            assert snapshot is snap and kw.pop("anchor") is anchor
            pairs = lambda m: None if m is None else [[k, v] for k, v in m.items()]  # noqa: E731
            given = [
                rid,
                who is not None,
                kw.pop("anchoring") is not None,
                kw.pop("live_root"),
                kw.pop("verified_paths"),
                kw.pop("verified_commits"),
                kw.pop("verified_versions"),
                kw.pop("verified_absent_paths"),
                pairs(kw.pop("verified_path_targets")),
                pairs(kw.pop("verified_absent_path_targets")),
                kw.pop("claims"),
                kw.pop("verified_head"),
            ]
            assert kw == {"verified_blobs": None}
            said("stamp", *given)
            if case["stale"]:
                return None, {"status": "stale"}
            return "stamped", None

        def respond(d: Any, stamped: Any, note: Any, sym: Any) -> Any:
            assert (stamped, sym) == ("stamped", "symbols")
            said("respond", note)
            return {"verified": "m1"}

        stubs = {
            "_advance_turn": advance,
            "_check_verify_args": check,
            "_load_verify_snapshot": load,
            "_verify_read_site": read_site,
            "compile_targets": compile_,
            "_refuse_unseen_attestations": unseen,
            "_verify_claims": claims_,
            "record_paths": paths_of,
            "_refuse_evidence_free_stamp": evidence,
            "check_symbol_citations": symbols,
            # The caller's linked worktree has no native twin yet.
            "linked_worktree": lambda *_args: None,
            # Nor have the ids of files that differ from the commit.
            "_uncommitted": lambda *_args: None,
            "_verified_head": head,
            "_stamp_or_stale": stamp,
            "_verify_response": respond,
        }
        patches = [mock.patch.object(hv, name, stub) for name, stub in stubs.items()]
        for p in patches:
            p.start()
        try:
            got = asyncio.run(
                hv.memory_verify(
                    cast(Any, deps),
                    "m1",
                    args["note"],
                    args["paths"],
                    args["commits"],
                    args["versions"],
                    args["absent"],
                    args["claims"],
                    None,
                    args["mode"],
                )
            )
            o: Any = "stale" if got == {"status": "stale"} else "response"
            assert o == "stale" or got == {"verified": "m1"}
        except ValueError as exc:
            o = {"refused": str(exc)}
        finally:
            for p in patches:
                p.stop()
        out.append({**case, "o": o, "calls": calls})
    return out


def generate_handler() -> dict[str, bytes]:
    lines = _handler_lines()
    header = {"k": "header", "count": len(lines)}
    return {"handlers_verify_handler.jsonl": jsonl([header, *lines])}
