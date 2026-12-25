"""Fixtures: path drift read over the host (``anchor_host_posix.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/anchor_host.rs``. Each drift row runs
the reference's own `verify_anchoring.detect_path_drift`, with its real
module functions (`_claim_key`, `_path_exists`, `_absent_by_sparsity`,
`_resolves_under`, `_worktree_root_is_live`, `_is_multi_segment_routelike`,
``os.path.isdir`` and `_RELATIVE_CITATION_RE`), over a scratch tree the
first row describes (``@`` stands for its resolved root): plain files, a
linked file, a dangling link, a linked root, a missing root and a sparse
checkout. ``HOME`` is the row's (``home``), the working directory is the
root, every ``GIT_*`` variable is unset, and the skip memo is cleared
before each row. A row's ``anchor`` is a `ClaimAnchor` built directly
from its root and rule; its convicting reading follows the rule.

The sparse checkout's ``.git`` is written from the tree row: its ``config``
and ``config.worktree`` texts, ``info/sparse-checkout`` and an index git
2.54 wrote once with ``GIT_CONFIG_NOSYSTEM=1`` and ``HOME`` at a scratch
root (four entries, ``gone/b.py`` and ``gone/c.py`` with the
skip-worktree bit, version 3), its stat fields zeroed and its trailing
SHA-1 written again. The bytes are pinned (``INDEX``, in hex in the
tree row), so the rows follow
them and not the git on PATH, and no git runs here.

Each drift row's ``o`` is the report's dict (``unconfirmed`` as path and
reason pairs), or ``{"raised": class}`` for what the call raised: an
outcome row, the class without its message. ``~nosuchuser/x.py`` names a
home nobody has: ``Path.expanduser`` refuses it, and the path is not there.

POSIX only: links on disk, paths spelled by ``posixpath``, and discovery
through ``os.path.realpath``. No row uses a linked common directory, a
FIFO or a device as ``.git``, or ``GIT_COMMON_DIR``.
"""

from __future__ import annotations

import base64
import contextlib
import os
import tempfile
from collections.abc import Iterator
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import verify_anchoring as va

from ._common import jsonl

INDEX = (
    "RElSQwAAAAMAAAAEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAACBpAAAAAAAAAAAAAAAAmF4B5gijRev"
    "LTT85M+981VWgyRyQAlAAGdvbmUvYi5weQAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAIGk"
    "AAAAAAAAAAAAAAAC8q1sdvARWmulsARWqEmBDn7AryBACUAAZ29uZS9jLnB5AAAAAAAAAAAAAAAAAAAA"
    "AAAAAAAAAAAAAAAAAAAAAAAAgaQAAAAAAAAAAAAAAAJ4mBkiYTsq+2AlBC/2vYeKwZlOhQAJa2VlcC9h"
    "LnB5AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAgaQAAAAAAAAAAAAAAAJLz+mOZAyChFETEmYPuHCb"
    "CvqIjgAPa2VlcC9kZWxldGVkLnB5AAAAVFJFRQAAAFMANCAyCoc41B7LTYNltyhxhmXu6IR++q14Z29u"
    "ZQAyIDAK1d6308MeHePDLm8qJZMfdCN4KvFrZWVwADIgMArUxewv1o8vRiSxMtScO3pxYlbzAmUJsKJb"
    "MjOElszv17rRb3MuhT90"
)

#: The scratch tree, in order: ``d`` a folder, ``f`` a file and its text,
#: ``x`` a file and its bytes in hex, ``l`` a link and its target.
TREE: tuple[tuple[str, str, str], ...] = (
    # HOME: `hd`, as `gen_commit_anchors` names its own. A path under a
    # folder named `home` reads as a host's to
    # test_no_golden_file_carries_a_host_fact.
    ("d", "hd", ""),
    ("f", "hd/notes.md", "n\n"),
    ("d", "w", ""),
    ("d", "w/src", ""),
    ("d", "w/docs", ""),
    ("f", "w/src/ok.py", "x = 1\n"),
    ("f", "w/docs/guide.md", "g\n"),
    ("l", "w/lnk.py", "@/w/src/ok.py"),
    ("l", "w/dangling.py", "@/nowhere.py"),
    ("l", "link", "@/w"),
    ("d", "api", ""),
    ("d", "sp", ""),
    ("d", "sp/keep", ""),
    ("f", "sp/keep/a.py", "a\n"),
    ("d", "sp/.git", ""),
    ("d", "sp/.git/objects", ""),
    ("d", "sp/.git/refs", ""),
    ("d", "sp/.git/refs/heads", ""),
    ("d", "sp/.git/info", ""),
    ("f", "sp/.git/HEAD", "ref: refs/heads/main\n"),
    (
        "f",
        "sp/.git/config",
        "[core]\n\trepositoryformatversion = 0\n\tbare = false\n"
        "[extensions]\n\tworktreeConfig = true\n",
    ),
    ("f", "sp/.git/config.worktree", "[core]\n\tsparseCheckout = true\n"),
    ("f", "sp/.git/info/sparse-checkout", "/keep/\n"),
    ("x", "sp/.git/index", base64.b64decode(INDEX).hex()),
)

H = "@/hd"
#: (body, verified, absent, worktree root, anchor (root, rule), HOME).
DRIFTS: tuple[
    tuple[
        str,
        tuple[str, ...],
        tuple[str, ...],
        str | None,
        tuple[str | None, str] | None,
        str,
    ],
    ...,
] = (
    ("", (), (), None, None, H),
    ("Edit @/w/src/ok.py and @/w/src/gone.py today.", (), (), None, None, H),
    ("See @/w/lnk.py, @/w/dangling.py and @/link/src/ok.py.", (), (), None, None, H),
    ("Notes in ~/notes.md and ~/absent.md.", (), (), None, None, H),
    ("Notes in ~/src/ok.py and ~/src/gone.py.", (), (), None, None, "@/w"),
    ("Call /api/v1/users or @/api/v1/users and @/w/docs/x/y.", (), (), None, None, H),
    ("See src/ok.py, src/gone.py and docs/guide.md.", (), (), "@/w", None, H),
    ("See src/ok.py, src/gone.py and docs/guide.md.", (), (), "@/link", None, H),
    ("See src/ok.py, src/gone.py and docs/guide.md.", (), (), "@/dead", None, H),
    ("Edit @/w/src/ok.py and @/w/src/gone.py today.", (), (), "@/dead", None, H),
    ("See missing/dir/a.py here.", (), (), "@/w", None, H),
    (
        "src/ok.py and @/w/src/ok.py",
        ("@/w/src/ok.py", "src/gone.py", "~/notes.md", "@/link/docs/guide.md"),
        ("@/w/src/gone.py", "@/w/src/ok.py", "src/ok.py", "@/elsewhere/a.py"),
        "@/w",
        None,
        H,
    ),
    (
        "src/ok.py and @/w/src/ok.py",
        ("@/w/src/ok.py", "src/gone.py", "~/notes.md"),
        ("@/w/src/gone.py", "~/absent.md"),
        None,
        None,
        H,
    ),
    (
        "src/ok.py, src/missing.py, docs/guide.md and @/w/src/gone.py",
        ("src/x.py",),
        ("src/ok.py",),
        None,
        ("@/w", "home_checkout"),
        H,
    ),
    (
        "src/ok.py, src/missing.py and @/w/src/gone.py",
        ("src/gone.py",),
        (),
        None,
        ("@/w", "project_checkout"),
        H,
    ),
    (
        "src/ok.py, src/missing.py and @/w/src/gone.py",
        (),
        (),
        None,
        ("@/link", "home_checkout"),
        H,
    ),
    (
        "src/ok.py and @/w/src/gone.py",
        ("src/ok.py",),
        (),
        None,
        (None, "no_live_checkout"),
        H,
    ),
    (
        "gone/b.py, keep/deleted.py, keep/a.py, gone/zz.py, new/n.py and @/sp/gone/c.py",
        (),
        (),
        None,
        ("@/sp", "home_checkout"),
        H,
    ),
    (
        "",
        ("@/sp/gone/b.py", "@/sp/keep/deleted.py", "gone/c.py"),
        ("@/sp/keep/a.py",),
        None,
        ("@/sp", "checkout"),
        H,
    ),
    (
        "",
        ("@/sp/gone/b.py", "@/sp/keep/deleted.py", "@/sp/new/x.py"),
        (),
        "@/sp",
        None,
        H,
    ),
    ("Edit ~nosuchuser/x.py now.", (), (), None, None, H),
    ("", ("~nosuchuser/x.py",), (), None, None, H),
    ("", ("~nosuchuser/x.py",), (), None, ("@/w", "home_checkout"), H),
    ("See src/ok.py.", (), (), None, ("~nosuchuser", "home_checkout"), H),
    ("", ("src/x.py",), (), None, ("~nosuchuser/w", "checkout"), H),
    ("", ("src/x.py",), (), None, ("~nosuchuser/w", "project_checkout"), H),
    ("See src/ok.py.", (), (), "~nosuchuser", None, H),
    ("See src/ok.py.", (), (), "~/../w", None, H),
    ("See src/ok.py.", (), (), None, ("~/../w", "home_checkout"), H),
)


def _build(root: str, tree: tuple[tuple[str, str, str], ...] = TREE) -> None:
    for kind, rel, text in tree:
        path = os.path.join(root, rel)
        if kind == "d":
            os.mkdir(path)
        elif kind == "f":
            Path(path).write_text(text, encoding="utf-8", newline="")
        elif kind == "x":
            Path(path).write_bytes(bytes.fromhex(text))
        else:
            os.symlink(text.replace("@", root), path)


def _placed(value: Any, root: str) -> Any:
    if isinstance(value, str):
        return value.replace(root, "@")
    if isinstance(value, list):
        return [_placed(v, root) for v in value]
    if isinstance(value, dict):
        return {k: _placed(v, root) for k, v in value.items()}
    return value


def _report(r: Any) -> Any:
    d = r.to_dict()
    if "unconfirmed" in d:
        d["unconfirmed"] = [[c["path"], c["reason"]] for c in d["unconfirmed"]]
    return d


@contextlib.contextmanager
def _host(root: str, home: str) -> Iterator[None]:
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env["HOME"] = home
    with mock.patch.dict(os.environ, env, clear=True), contextlib.chdir(root):
        yield


def generate_posix() -> dict[str, bytes]:
    """``anchor_host_posix.jsonl``: POSIX only (links, `posixpath`)."""
    rows: list[dict[str, Any]] = [{"k": "tree", "t": [list(e) for e in TREE]}]
    with tempfile.TemporaryDirectory() as scratch:
        root = os.path.join(os.path.realpath(scratch), "R")
        os.mkdir(root)
        _build(root)

        def at(s: str) -> str:
            return s.replace("@", root)

        for body, vp, ap, wroot, spec, home in DRIFTS:
            row: dict[str, Any] = {"k": "d", "body": body, "home": home}
            if vp:
                row["vp"] = list(vp)
            if ap:
                row["ap"] = list(ap)
            if wroot is not None:
                row["root"] = wroot
            anchor = None
            if spec is not None:
                row["anchor"] = list(spec)
                aroot = None if spec[0] is None else at(spec[0])
                anchor = va.ClaimAnchor(root=aroot, rule=spec[1])
            va._clear_skip_memo()
            with _host(root, at(home)):
                try:
                    out = _report(
                        va.detect_path_drift(
                            at(body),
                            verified_paths=tuple(at(p) for p in vp),
                            absent_paths=tuple(at(p) for p in ap),
                            worktree_root=None if wroot is None else at(wroot),
                            anchor=anchor,
                        )
                    )
                except Exception as e:  # noqa: BLE001 - the class is the outcome
                    out = {"raised": type(e).__name__}
            va._clear_skip_memo()
            row["o"] = _placed(out, root)
            rows.append(row)
    return {
        "anchor_host_posix.jsonl": jsonl([{"k": "header", "cases": len(rows)}, *rows])
    }
