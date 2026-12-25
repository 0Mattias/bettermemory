"""Golden cases for the reads a resolution makes of its machine, over
real files (the native `membership::live::Live`).

``membership_live_posix.jsonl`` (POSIX only: the cases make symbolic
links, and a path is spelled as the host spells it). The first row names
the cases; each other row has ``f``:

- ``file``: `membership_queries.filed_elsewhere` over a model that
  answers one checkout with one view at ``view`` and records the id whose
  binding is asked (``asked``). ``o`` is its answer, or ``{"raised":
  class}``.
- ``view``: `location.view_path` of ``folder``, as `prefetch_declared`
  reads a declared folder. ``o`` is the spelling, or ``{"raised": class}``.
- ``damaged``: `location._is_damaged` of ``entry``, the ``.git`` (where
  ``repository``) or the project file of a folder.
- ``token_read``: `membership_resolve._token_read`, the cases of
  `gen_membership_rung` that patch no eviction.

``tree`` is what the case's own root holds, in order: ``[path, "dir"]``,
``[path, "file", text]``, ``[path, "padded", text]`` (the text and 65,536
``#`` after it) or ``[path, "link", target]``. A path, a
``view``, a ``folder`` and a spelling are written with ``<R>`` for that
root (its real path); a link's target is relative. A text holding a
surrogate is written as `gen_membership_rows.enc` writes it.
"""

from __future__ import annotations

import os
import tempfile
from types import SimpleNamespace
from typing import Any

from bettermemory import location
from bettermemory import membership_queries as mq

from ._common import jsonl
from .gen_membership_rows import enc
from .gen_membership_rung import _token_read_cases

_ID = "bmp_0123456789ABCDEFGHJKMNPQRS"
_GOOD = f'[project]\nid = "{_ID}"\n'
_NAME = "bettermemory.toml"
_PAD = 64 * 1024


def _build(root: str, tree: list[list[str]]) -> None:
    for entry in tree:
        path = entry[0].replace("<R>", root)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        if entry[1] == "dir":
            os.makedirs(path, exist_ok=True)
        elif entry[1] in ("file", "padded"):
            with open(path, "w", encoding="utf-8", newline="") as fh:
                fh.write(entry[2] + "#" * (_PAD if entry[1] == "padded" else 0))
        else:
            os.symlink(entry[2], path)


def _file_cases() -> list[dict[str, Any]]:
    at = f"<R>/a/{_NAME}"
    good = [[at, "file", _GOOD]]
    return [
        {"n": "good", "tree": good, "view": "<R>/a"},
        {
            "n": "named",
            "tree": [[at, "file", _GOOD + 'name = "n"\nboundary = true\n']],
            "view": "<R>/a",
        },
        {"n": "trailing", "tree": good, "view": "<R>/a/"},
        {"n": "doubled", "tree": good, "view": "<R>//a//"},
        {"n": "dotted", "tree": good, "view": "<R>/./a/."},
        {"n": "parent", "tree": [*good, ["<R>/b", "dir"]], "view": "<R>/b/../a"},
        {"n": "no_file", "tree": [["<R>/a", "dir"]], "view": "<R>/a"},
        {"n": "no_folder", "tree": [], "view": "<R>/a"},
        {"n": "under_a_file", "tree": [["<R>/a", "file", "x"]], "view": "<R>/a"},
        {"n": "not_toml", "tree": [[at, "file", "[project\n"]], "view": "<R>/a"},
        {"n": "no_table", "tree": [[at, "file", 'id = "x"\n']], "view": "<R>/a"},
        {
            "n": "bad_id",
            "tree": [[at, "file", '[project]\nid = "bmp_no"\n']],
            "view": "<R>/a",
        },
        {"n": "no_id", "tree": [[at, "file", "[project]\n"]], "view": "<R>/a"},
        {"n": "empty", "tree": [[at, "file", ""]], "view": "<R>/a"},
        {"n": "a_folder", "tree": [[at, "dir"]], "view": "<R>/a"},
        {
            "n": "too_large",
            "tree": [[at, "padded", _GOOD]],
            "view": "<R>/a",
        },
        {
            "n": "linked_file",
            "tree": [[f"<R>/b/{_NAME}", "file", _GOOD], [at, "link", f"../b/{_NAME}"]],
            "view": "<R>/a",
        },
        {
            "n": "linked_folder",
            "tree": [*good, ["<R>/l", "link", "a"]],
            "view": "<R>/l",
        },
        {"n": "dangling", "tree": [[at, "link", "nowhere"]], "view": "<R>/a"},
        {"n": "looped", "tree": [[at, "link", _NAME]], "view": "<R>/a"},
        {"n": "nul", "tree": good, "view": "<R>/a\x00"},
        {"n": "surrogate", "tree": good, "view": "<R>/a\ud800"},
    ]


def _damaged_cases() -> list[dict[str, Any]]:
    git, file = "<R>/a/.git", f"<R>/a/{_NAME}"
    head = f"{git}/HEAD"
    repositories: list[tuple[str, list[list[str]]]] = [
        ("shell", [[f"{git}/objects", "dir"]]),
        ("empty_head", [[head, "file", ""]]),
        ("head_link", [[head, "link", "refs/heads/gone"]]),
        ("pointer", [[git, "file", "gitdir: /nowhere\n"]]),
        ("link", [[git, "link", "nowhere"]]),
        ("linked_shell", [["<R>/b/objects", "dir"], [git, "link", "../b"]]),
    ]
    files: list[tuple[str, list[list[str]]]] = [
        ("table_out", [[file, "file", '[tool]\nname = "x"\n']]),
        ("commented", [[file, "file", "# [project]\n"]]),
        ("emptied", [[file, "file", ""]]),
        ("marks", [[file, "file", "<<<<<<< HEAD\n" + _GOOD]]),
        ("wrong_id", [[file, "file", '[project]\nid = "bmp_no"\n']]),
        ("folder", [[file, "dir"]]),
    ]
    return [
        {
            "n": f"damaged_{n}",
            "tree": tree,
            "entry": git if repository else file,
            "repository": repository,
        }
        for repository, cases in ((True, repositories), (False, files))
        for n, tree in cases
    ]


def _filed(view: str) -> tuple[Any, list[str]]:
    asked: list[str] = []

    def binding(file_id: str) -> str:
        asked.append(file_id)
        return "P2"

    k = SimpleNamespace(
        project="P1", views_on=lambda machine: [SimpleNamespace(path=view)]
    )
    model = SimpleNamespace(
        machine="M",
        checkout=lambda kid: k,
        file_binding=binding,
        canonical=lambda project: None,
    )
    try:
        got: Any = mq.filed_elsewhere(model, SimpleNamespace(checkout="K1"))  # type: ignore[arg-type]
    except Exception as exc:  # noqa: BLE001 - the class is the case's answer
        got = {"raised": type(exc).__name__}
    return got, asked


def _view_cases() -> list[dict[str, Any]]:
    tree = [
        ["<R>/a/b", "dir"],
        ["<R>/l", "link", "a"],
        ["<R>/f", "file", "x"],
        ["<R>/gone", "link", "nowhere"],
    ]
    folders = [
        "<R>/a",
        "<R>/a/",
        "<R>/a//b/",
        "<R>/a/./b/..",
        "<R>/l",
        "<R>/l/b",
        "<R>/l/missing/x",
        "<R>/missing",
        "<R>/f",
        "<R>/f/x",
        "<R>/gone",
        "<R>/gone/x",
        "<R>/a\x00",
        "<R>/a\ud800",
        "/",
        "//",
    ]
    return [
        {"n": f"view_{i}", "tree": tree, "folder": d} for i, d in enumerate(folders)
    ]


def _viewed(root: str, folder: str) -> Any:
    try:
        got = location.view_path(folder.replace("<R>", root))
    except Exception as exc:  # noqa: BLE001 - the class is the case's answer
        return {"raised": type(exc).__name__}
    if got == root or got.startswith(root + "/"):
        return "<R>" + got[len(root) :]
    return got


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = []
    with tempfile.TemporaryDirectory() as tmp:
        top = os.path.realpath(tmp)
        for i, case in enumerate(_file_cases()):
            root = os.path.join(top, f"f{i}")
            os.makedirs(root)
            _build(root, case["tree"])
            got, asked = _filed(case["view"].replace("<R>", root))
            rows.append(
                {
                    "f": "file",
                    **case,
                    "view": enc(case["view"]),
                    "o": got,
                    "asked": asked,
                }
            )
        for i, case in enumerate(_view_cases()):
            root = os.path.join(top, f"v{i}")
            os.makedirs(root)
            _build(root, case["tree"])
            got = enc(_viewed(root, case["folder"]))
            rows.append({"f": "view", **case, "folder": enc(case["folder"]), "o": got})
        for i, case in enumerate(_damaged_cases()):
            root = os.path.join(top, f"d{i}")
            os.makedirs(root)
            _build(root, case["tree"])
            entry = case["entry"].replace("<R>", root)
            got = location._is_damaged(entry, case["repository"])
            rows.append({"f": "damaged", **case, "o": got})
        reads = [
            r for r in _token_read_cases(os.path.join(top, "t")) if not r.get("evicted")
        ]
    head = {"cases": [r.get("n", r["f"]) for r in [*rows, *reads]]}
    return {"membership_live_posix.jsonl": jsonl([head, *rows, *reads])}
