"""Fixtures: a caller's earlier tree and its machineless caller
(``location_early.jsonl``, and ``location_early_posix.jsonl`` on disk).

The native build reads them in
``native/crates/bettermemory-core/src/location_early.rs``. This pins it
to `location`'s `_earlier_tree` and `_machineless`, each driven with
recording doubles, and to `_location_probe.view_path` over paths that do
not encode.

Nothing reads the machine. For `_earlier_tree`, the model's
`checkouts()` (which raises where the case says so),
`location.earliest_naming`, `gitdir_pin.recorded` and `gitdir_pin.put`
are the case's, each recording its call. For `_machineless`,
`bettermemory.membership.Membership` (imported inside the function, so
patching `location.Membership` would do nothing) and `location.view_path`
are the case's. `view_path` rows run the reference's own function with
`_VIEW_PATHS` as `posixpath`, on absolute paths whose first part does not
exist, so no host and no working directory enters the answer.

Each line holds ``k`` and the case's inputs, and ``r``:

- ``earlier``: ``cap`` (``tr`` tree_recorded, ``g`` git_dir, ``key``
  ``[device, inode, birth]``, ``root``), ``ks`` (checkouts, each ``key``
  and ``v``, its views ``[machine, path, first_seen, order]``),
  ``raises`` (`checkouts()` raises), ``nm`` (what `earliest_naming`
  answers), ``pin`` (what `recorded` answers: null or ``[git_dir,
  tree]``), ``put`` (what `put` answers); ``r`` is ``calls`` and ``a``
  (true, false, ``"raised"`` or ``"declined"``);
- ``machineless``: ``cwd``, ``session``, ``text`` (``error.strerror or
  str(error)``, the text the caller passes), ``stand`` (null or
  ``[path, checkout]``), ``sr`` and ``res`` (what `session_resolution`
  and `resolve` answer), ``raises`` (`Membership(...)` raises), ``strict``;
  ``r`` is ``calls``, ``loc`` and ``res``, or ``"raised"``;
- ``view_path``: ``p``; ``r`` is the view's path.

A text that holds a surrogate is written as ``{"cps": [...]}``.

``location_early_posix.jsonl`` runs the reference on a scratch tree with
links (POSIX only: the tree holds symbolic links, and the paths are
`posixpath`'s), its folder written ``@``:

- ``earlier``: `_earlier_tree` with the real `earliest_naming` over the
  views ``v`` (earliest first; one may not encode, `_view` then reads it
  as gone), the model's `checkouts()` and `gitdir_pin` recording as
  above; ``r`` is ``calls`` and ``a``;
- ``view_path``: `view_path` of ``p``, a text that may be spelled
  otherwise than its bytes decode (`realpath` over a `str` keeps each
  part it reads that is no link); ``r`` is the view's path.
"""

from __future__ import annotations

import os
import posixpath
import tempfile
import types
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import _location_probe as LP
from bettermemory import gitdir_pin as GP
from bettermemory import location as L
from bettermemory import membership as MB
from bettermemory.location_git import Capture
from bettermemory.membership_records import (
    Checkout,
    Location,
    ObjectKey,
    Resolution,
    View,
)

from ._common import has_surrogate, jsonl


class _Raised(Exception):
    pass


def _t(text: str | None) -> Any:
    """A text, or its code points where it holds a surrogate."""
    if text is None or not has_surrogate(text):
        return text
    return {"cps": [ord(c) for c in text]}


def _u(spec: Any) -> Any:
    """The text `_t` wrote."""
    if isinstance(spec, dict):
        return "".join(chr(c) for c in spec["cps"])
    return spec


def _key(spec: Any) -> ObjectKey | None:
    if spec is None:
        return None
    return ObjectKey(spec[0], spec[1], spec[2])


def _checkout(i: int, spec: dict[str, Any]) -> Checkout:
    views = tuple(
        View(f"k{i}", v[0], _u(v[1]), _u(v[2]), _u(v[2]), v[3]) for v in spec["v"]
    )
    return Checkout(
        id=f"k{i}",
        project="p",
        machine="m1",
        kind="linked",
        object_key=_key(spec.get("key")),
        common_object_key=None,
        git_dir="/g",
        token=None,
        token_status="n/a",
        stamps=(),
        last_head=None,
        branch=None,
        remotes=(),
        manifest=None,
        legacy=False,
        retired=False,
        registered="2026-01-01T00:00:00+00:00",
        views=views,
    )


def _earlier(case: dict[str, Any]) -> dict[str, Any]:
    calls: list[Any] = []
    spec = case["cap"]
    key = spec.get("key")
    cap = Capture(
        cwd="/w",
        state=L.REPO,
        root=_u(spec.get("root")),
        git_dir=_u(spec.get("g")),
        object_key=None if key is None else (key[0], key[1], key[2]),
        tree_recorded=spec.get("tr", True),
    )

    class Model:
        machine = "m1"

        def checkouts(self) -> list[Checkout]:
            calls.append(["checkouts"])
            if case.get("raises"):
                raise _Raised
            return [_checkout(i, k) for i, k in enumerate(case.get("ks", []))]

    def naming(views: list[str], tree: str | None, git_dir: str) -> str | None:
        calls.append(["naming", [_t(v) for v in views], _t(tree), _t(git_dir)])
        return _u(case.get("nm"))

    def recorded(git_dir: str) -> Any:
        calls.append(["recorded", _t(git_dir)])
        pin = case.get("pin")
        return None if pin is None else GP.Pin(Path("/pins/x.json"), pin[0], pin[1])

    def put(git_dir: str, tree: str, previous: Any = None) -> bool:
        prev = None if previous is None else [previous.git_dir, previous.tree]
        calls.append(["put", _t(git_dir), _t(tree), prev])
        return bool(case.get("put"))

    with (
        mock.patch.object(L, "earliest_naming", naming),
        mock.patch.object(GP, "recorded", recorded),
        mock.patch.object(GP, "put", put),
    ):
        try:
            a: Any = L._earlier_tree(Model(), cap)  # type: ignore[arg-type]
        except _Raised:
            a = "raised"
    return {"calls": calls, "a": a}


def _res(spec: dict[str, Any]) -> Resolution:
    return Resolution(
        outcome=spec["o"],
        project=spec.get("p"),
        checkout=spec.get("c"),
        rule=spec.get("rule", "r"),
        lines=tuple(spec.get("lines", ())),
    )


def _res_json(res: Resolution) -> dict[str, Any]:
    return {
        "o": res.outcome,
        "p": res.project,
        "c": res.checkout,
        "rule": res.rule,
        "lines": list(res.lines),
    }


def _loc_json(loc: Location) -> dict[str, Any]:
    return {
        "machine": loc.machine,
        "cwd": _t(loc.cwd),
        "state": loc.state,
        "root": loc.root,
        "kind": loc.kind,
        "git_dir": loc.git_dir,
        "token_status": loc.token_status,
        "detail": _t(loc.detail),
        "session": loc.session,
    }


def _error(spec: list[Any]) -> OSError:
    return OSError(*spec)


def _machineless(case: dict[str, Any]) -> dict[str, Any]:
    calls: list[Any] = []

    class Model:
        def __init__(self, store: Any, machine: str, *, session: Any = None) -> None:
            calls.append(["model", store.path, machine, session])
            if case.get("raises"):
                raise _Raised

        def session_resolution(self, loc: Location, res: Resolution, path: str) -> Any:
            calls.append(["sr", _t(loc.cwd), res.checkout, path])
            sr = case.get("sr")
            return None if sr is None else _res(sr)

        def resolve(self, loc: Location, *, strict: bool) -> Resolution:
            calls.append(["resolve", _t(loc.cwd), loc.machine, strict])
            return _res(case.get("res", {"o": "indeterminate", "p": "prov"}))

    def view_path(path: str) -> str:
        calls.append(["vp", _t(path)])
        return "/real" + path

    stand = case.get("stand")
    held = None
    if stand is not None:
        held = types.SimpleNamespace(
            path=stand[0],
            resolution=Resolution("silent", "p", stand[1], "r"),
        )
    config = types.SimpleNamespace(
        membership=types.SimpleNamespace(strict=case.get("strict", False))
    )
    err = _error(case["err"])
    L._clear_stands()
    with (
        mock.patch.object(MB, "Membership", Model),
        mock.patch.object(L, "view_path", view_path),
    ):
        try:
            c = L._machineless(
                types.SimpleNamespace(path="/s"),  # type: ignore[arg-type]
                config,  # type: ignore[arg-type]
                _u(case.get("cwd")),
                case.get("session"),
                err,
                held,  # type: ignore[arg-type]
            )
        except _Raised:
            return {"calls": calls, "r": "raised"}
    return {
        "calls": calls,
        "loc": _loc_json(c.location),
        "res": _res_json(c.resolution),
    }


def _view_path(case: dict[str, Any]) -> Any:
    with mock.patch.object(LP, "_VIEW_PATHS", posixpath):
        return _t(LP.view_path(_u(case["p"])))


K1 = ["5", "100", "77"]


def _view(machine: str, path: str, first: str, order: int) -> list[Any]:
    return [machine, _t(path), _t(first), order]


def _earlier_cases() -> list[dict[str, Any]]:
    cap = {"tr": True, "g": "/g/wt", "key": K1, "root": "/w"}
    two = [
        {
            "key": ["9", "100", "77"],
            "v": [
                _view("m1", "/a", "2026-01-02", 1),
                _view("m2", "/elsewhere", "2026-01-01", 0),
                _view("m1", "/b", "2026-01-01", 3),
            ],
        },
        {"key": ["5", "101", "77"], "v": [_view("m1", "/other-inode", "2025", 0)]},
        {"key": None, "v": [_view("m1", "/no-key", "2025", 0)]},
        {"key": ["5", "100", "78"], "v": [_view("m1", "/other-birth", "2025", 0)]},
        {"key": ["7", "100", None], "v": [_view("m1", "/no-birth", "2026-01-01", 2)]},
    ]
    out: list[dict[str, Any]] = [
        # The guard: `checkouts` raises, so a call would show.
        {"cap": {**cap, "tr": False}, "raises": True},
        {"cap": {**cap, "g": None}, "raises": True},
        {"cap": {**cap, "key": None}, "raises": True},
        # Past the guard, `checkouts` raises.
        {"cap": cap, "raises": True},
        # No checkout: `earliest_naming` is still asked, with no view.
        {"cap": cap, "ks": [], "nm": None},
        {"cap": {**cap, "root": None}, "ks": [], "nm": None},
        # Keys on another device; birth present, absent, different; views
        # on two machines; sorted by first_seen, then order.
        {"cap": cap, "ks": two, "nm": "/b", "pin": None, "put": True},
        {"cap": cap, "ks": two, "nm": "/a", "pin": ["/g/wt", "/old"], "put": False},
        {"cap": cap, "ks": two, "nm": None},
        {"cap": {**cap, "key": ["5", "100", None]}, "ks": two, "nm": "/x", "put": True},
        # Equal first_seen broken by order, and exact ties kept in
        # checkout order (a stable sort).
        {
            "cap": cap,
            "ks": [
                {
                    "key": K1,
                    "v": [
                        _view("m1", "/o9", "2026-03-01", 9),
                        _view("m1", "/o2", "2026-03-01", 2),
                        _view("m1", "/later", "2026-03-02", 0),
                    ],
                },
                {
                    "key": K1,
                    "v": [
                        _view("m1", "/tie-second", "2026-03-01", 2),
                        _view("m1", "/early", "2026-02-28", 99),
                    ],
                },
            ],
            "nm": "/o2",
            "put": True,
        },
        # first_seen by code points: U+FF61 sorts before U+1F600, which
        # UTF-16 would put first.
        {
            "cap": cap,
            "ks": [
                {
                    "key": K1,
                    "v": [
                        _view("m1", "/astral", "2026-\U0001f600", 0),
                        _view("m1", "/bmp", "2026-｡", 1),
                    ],
                }
            ],
            "nm": None,
        },
        # A view path past U+DC80-U+DCFF encodes (surrogateescape).
        {
            "cap": cap,
            "ks": [{"key": K1, "v": [_view("m1", "/x\udc80y", "2026", 0)]}],
            "nm": "/x\udc80y",
            "put": True,
        },
        # A lone U+D800 in a view path: handed on as it is (the real
        # `earliest_naming` reads it as gone and follows the next view).
        {
            "cap": cap,
            "ks": [
                {
                    "key": K1,
                    "v": [
                        _view("m1", "/fine", "2026-01-01", 0),
                        _view("m1", "/bad\ud800", "2026-01-02", 1),
                    ],
                }
            ],
            "nm": "/fine",
            "put": True,
        },
        # The same view on another machine: not given.
        {
            "cap": cap,
            "ks": [{"key": K1, "v": [_view("m2", "/bad\ud800", "2026", 0)]}],
            "nm": None,
        },
    ]
    for c in out:
        if "nm" in c:
            c["nm"] = _t(c["nm"])
    return out


def _machineless_cases() -> list[dict[str, Any]]:
    base: dict[str, Any] = {"err": [2, "no state"], "session": "s1"}
    return [
        {**base, "cwd": "/w/x"},
        {**base, "cwd": None},
        {**base, "cwd": None, "session": None},
        {**base, "cwd": "/w", "err": ["plain words"]},
        {**base, "cwd": "/w", "err": [13, ""]},
        {**base, "cwd": "/w", "err": [13, "Permission denied", "/state"]},
        {**base, "cwd": "/w", "err": []},
        {**base, "cwd": "/w\ud800", "err": [2, "line\nbreak"]},
        {**base, "cwd": "/w", "strict": True, "res": {"o": "deferred", "p": None}},
        {
            **base,
            "cwd": "/w",
            "stand": ["/w", "k1"],
            "sr": {"o": "stand", "p": "p", "c": "k1"},
        },
        {**base, "cwd": "/w", "stand": ["/w", "k1"]},
        {**base, "cwd": "/w", "raises": True},
    ]


def _view_path_cases() -> list[dict[str, Any]]:
    paths = [
        "/\ud800/x/",
        "/\ud800/../b//",
        "/\udfff",
        "/\ud800//",
        "/nonexistent-locglue/a\udc80b/",
        # The bytes of `é` spelled by their escapes: kept so.
        "/nonexistent-locglue/\udcc3\udca9/",
        "/\ud800/./y/../z",
    ]
    return [{"p": _t(p)} for p in paths]


def _lines() -> list[dict[str, Any]]:
    lines: list[dict[str, Any]] = []
    for case in _earlier_cases():
        lines.append({"k": "earlier", **case, "r": _earlier(case)})
    for case in _machineless_cases():
        text = _error(case["err"])
        line = {
            "k": "machineless",
            **case,
            "cwd": _t(case.get("cwd")),
            "text": _t(text.strerror or str(text)),
        }
        line["r"] = _machineless(case)
        lines.append(line)
    for case in _view_path_cases():
        lines.append({"k": "view_path", **case, "r": _view_path(case)})
    return lines


def generate() -> dict[str, bytes]:
    lines = _lines()
    header = {"fixture": "location_early", "cases": len(lines)}
    return {"location_early.jsonl": jsonl([header, *lines])}


# ---------------------------------------------------------------------------
# On disk (POSIX)
# ---------------------------------------------------------------------------

#: A git directory kept apart at ``@/sep.git``, named by the ``.git``
#: files of ``fine``, ``w`` (the capture's tree), the folder ``é`` and
#: ``real/é``; ``lnk`` links to ``@/real``, ``elink`` to ``é``.
_TREE = [
    ["f", "sep.git/HEAD", "ref: refs/heads/main\n"],
    ["d", "sep.git/objects"],
    ["d", "sep.git/refs"],
    ["f", "sep.git/config", "[core]\n\trepositoryformatversion = 0\n"],
    ["f", "fine/.git", "gitdir: @/sep.git\n"],
    ["f", "w/.git", "gitdir: @/sep.git\n"],
    ["f", "\u00e9/.git", "gitdir: @/sep.git\n"],
    ["f", "real/\u00e9/.git", "gitdir: @/sep.git\n"],
    ["d", "other"],
    ["l", "lnk", "@/real"],
    ["l", "elink", "\u00e9"],
]

_BAD = "/bad\ud800"
_ESC = "\udcc3\udca9"

#: The views of each ``earlier`` row, earliest first.
_EARLIER_VIEWS = [
    ["@/fine", _BAD],
    [_BAD, "@/fine"],
    ["@/gone", _BAD],
    [_BAD],
    [_BAD, "@/other", "@/fine"],
    [_BAD, "@/w", "@/fine"],
    [f"@/{_ESC}"],
    [_BAD, f"@/lnk/{_ESC}"],
    [f"@/lnk/../{_ESC}/"],
    ["@/\u00e9"],
    ["@/elink"],
]

#: The paths of each ``view_path`` row.
_VIEW_PATHS = [
    f"@/{_ESC}",
    f"@/{_ESC}/",
    f"@/nowhere/{_ESC}/",
    f"@/lnk/{_ESC}",
    f"@/lnk/../{_ESC}",
    f"@/elink/{_ESC}",
    "@/elink/x\udcf0\udc9f\udc98\udc80y",
    "@/lnk/\u00e9",
    f"@/lnk/{_BAD[1:]}/..",
]


@contextmanager
def _scratch() -> Iterator[str]:
    with tempfile.TemporaryDirectory() as tmp:
        yield os.path.realpath(tmp)


def _build(root: str) -> None:
    for entry in _TREE:
        at = os.path.join(root, entry[1])
        if entry[0] == "d":
            os.makedirs(at, exist_ok=True)
        elif entry[0] == "f":
            os.makedirs(os.path.dirname(at), exist_ok=True)
            Path(at).write_bytes(entry[2].replace("@", root).encode())
        else:
            os.makedirs(os.path.dirname(at), exist_ok=True)
            os.symlink(entry[2].replace("@", root), at)


def _back(value: Any, root: str) -> Any:
    """`value` with the scratch folder written ``@``, each text as `_t`
    writes it."""
    if isinstance(value, str):
        return _t(value.replace(root, "@"))
    if isinstance(value, list | tuple):
        return [_back(v, root) for v in value]
    return value


def _earlier_on_disk(root: str, views: list[str]) -> dict[str, Any]:
    calls: list[Any] = []
    git_dir = f"{root}/sep.git"
    st = os.stat(git_dir)
    cap = Capture(
        cwd=f"{root}/w",
        state=L.REPO,
        root=f"{root}/w",
        git_dir=git_dir,
        object_key=(str(st.st_dev), str(st.st_ino), None),
        tree_recorded=True,
    )
    spec = {
        "key": [str(st.st_dev), str(st.st_ino), None],
        "v": [["m1", v.replace("@", root), "2026", i] for i, v in enumerate(views)],
    }

    class Model:
        machine = "m1"

        def checkouts(self) -> list[Checkout]:
            calls.append(["checkouts"])
            return [_checkout(0, spec)]

    def recorded(git_dir: str) -> Any:
        calls.append(["recorded", git_dir])
        return None

    def put(git_dir: str, tree: str, previous: Any = None) -> bool:
        calls.append(["put", git_dir, tree, previous])
        return True

    with (
        mock.patch.object(GP, "recorded", recorded),
        mock.patch.object(GP, "put", put),
    ):
        a = L._earlier_tree(Model(), cap)  # type: ignore[arg-type]
    return {"calls": _back(calls, root), "a": a}


def _posix_lines() -> list[dict[str, Any]]:
    lines: list[dict[str, Any]] = []
    for views in _EARLIER_VIEWS:
        with _scratch() as root:
            _build(root)
            lines.append(
                {
                    "k": "earlier",
                    "v": [_t(v) for v in views],
                    "r": _earlier_on_disk(root, views),
                }
            )
    for path in _VIEW_PATHS:
        with _scratch() as root:
            _build(root)
            got = LP.view_path(path.replace("@", root))
            lines.append({"k": "view_path", "p": _t(path), "r": _back(got, root)})
    return lines


def generate_posix() -> dict[str, bytes]:
    lines = _posix_lines()
    header = {"fixture": "location_early_posix", "cases": len(lines)}
    return {"location_early_posix.jsonl": jsonl([header, *lines])}
