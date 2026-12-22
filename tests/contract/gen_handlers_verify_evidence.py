"""Fixtures: the evidence gate and the unseen-paths gate of
``handlers/verify.py`` over the host (``handlers_verify_evidence.jsonl``,
``handlers_verify_unseen.jsonl``).

The native build reads it in
``native/crates/bettermemory-core/src/handlers/verify/bound.rs``. Each row
runs the reference's own `_refuse_evidence_free_stamp` (220-285), nothing
replaced: `_worktree_root_is_live`, `detect_path_drift` and
`_relative_to_root` read the scratch tree of `gen_anchor_host` with nine
more files (the first row, ``@`` its resolved root), with ``HOME`` the row's, the working
directory the root and every ``GIT_*`` variable unset.

A row holds ``id``, ``body``, ``origin`` (`origin_root`, absent: None),
``flags`` (`attests_paths`, `attests_absence`, `declares_claims`),
``anchor`` (``[root, rule]`` of a `ClaimAnchor`, absent: none) and
``home``. ``o`` is ``{"ok": null}``, ``{"err": message}`` for the
ValueError (the root spelled ``@``) or ``{"raised": class}`` for anything
else the call raised.

``handlers_verify_unseen.jsonl`` runs `_refuse_unseen_attestations`
(490-555) the same way, `unverifiable_attestations` its own. A row holds
``paths`` (the handler's `LiteralPaths`, null: no list passed), the
snapshot's ``stored`` (`verified_paths`) and ``targets``
(`verified_path_targets` as ``[key, target]`` pairs in order, absent:
None), ``origin``, ``anchor``, ``live`` (`live_root`) and ``home``.

POSIX only, as ``anchor_host_posix.jsonl`` is: links on disk and paths
spelled by ``posixpath``.
"""

from __future__ import annotations

import os
import tempfile
from pathlib import Path
from types import SimpleNamespace
from typing import Any, cast

from bettermemory import verify_anchoring as va
from bettermemory.attestation_paths import LiteralPaths
from bettermemory.handlers import verify as hv

from ._common import jsonl
from .gen_anchor_host import TREE, _build, _host

H = "@/home"
#: The HOME of the rows whose body cites a file there by its absolute path:
#: a folder of its own, as ``@/home/...`` reads as a host's /home/ to
#: `gen_store_files.host_fact`.
HM = "@/hm"
NO = (False, False, False)
ABS = "Edit @/w/src/ok.py and @/w/src/gone.py today."
REL = "See src/ok.py, src/gone.py and docs/guide.md."
MANY = (
    "Read @/w/src/ok.py, @/w/docs/guide.md, @/w/lnk.py, @/link/src/ok.py, "
    "@/link/docs/guide.md, @/hm/notes.md, ~/notes.md, @/sp/keep/a.py, "
    "@/link/lnk.py, @/sp/.git/config and @/w/src/gone.py."
)

#: Nine more files, for a refusal that lists more than it shows, and the
#: HOME `HM` with the file `MANY` cites in it.
EXTRA: tuple[tuple[str, str, str], ...] = (
    ("d", "w/pkg", ""),
    *(("f", f"w/pkg/m{i}.py", "m\n") for i in range(9)),
    ("d", "hm", ""),
    ("f", "hm/notes.md", "n\n"),
)
EIGHT = "See " + ", ".join(f"pkg/m{i}.py" for i in range(8)) + "."
NINE = "See " + ", ".join(f"pkg/m{i}.py" for i in range(9)) + "."
TEN = NINE[:-1] + ", pkg/gone.py and @/w/src/ok.py."

Case = tuple[
    str, str, str | None, tuple[bool, bool, bool], tuple[str | None, str] | None, str
]

#: (id, body, origin root, flags, anchor (root, rule), HOME).
CASES: tuple[Case, ...] = (
    # evidence named: nothing is read
    ("m-1", ABS, None, (True, False, False), None, H),
    ("m-1", ABS, None, (False, True, False), None, H),
    ("m-1", ABS, None, (False, False, True), None, H),
    ("m-1", "See ~nosuchuser/x.py.", "~nosuchuser", (False, False, True), None, H),
    # no evidence, no anchor
    ("m-1", "", None, NO, None, H),
    ("m-1", "nothing cited here", "@/w", NO, None, H),
    ("m-2", ABS, None, NO, None, H),
    ("m-2", ABS, "@/w", NO, None, H),
    ("m-2", ABS, "@/w/src", NO, None, H),
    ("m-2", ABS, "@/link", NO, None, H),
    ("m-2", ABS, "@/dead", NO, None, H),
    ("m-2", ABS, "@/w/src/ok.py", NO, None, H),
    ("m-2", ABS, "w", NO, None, H),
    ("m-2", ABS, "~/../w", NO, None, H),
    ("m-2", "Edit @/w/src/gone.py and @/nowhere.py.", "@/w", NO, None, H),
    ("m-3", REL, None, NO, None, H),
    ("m-3", REL, "@/w", NO, None, H),
    ("m-3", REL, "@/link", NO, None, H),
    ("m-3", REL, "@/dead", NO, None, H),
    ("m-3", REL, "w", NO, None, H),
    (
        "m-3",
        "See @/w/lnk.py, @/w/dangling.py and @/link/src/ok.py.",
        "@/w",
        NO,
        None,
        H,
    ),
    ("m-3", "Notes in ~/notes.md and ~/absent.md.", None, NO, None, H),
    ("m-3", "Notes in ~/notes.md and ~/absent.md.", "@/home", NO, None, H),
    ("m-3", "Notes in ~/src/ok.py and ~/src/gone.py.", "@/w", NO, None, "@/w"),
    (
        "m-3",
        "Call /api/v1/users or @/api/v1/users and @/w/docs/x/y.",
        None,
        NO,
        None,
        H,
    ),
    ("m-3", "See keep/a.py and gone/b.py.", "@/sp", NO, None, H),
    ("a id", MANY, None, NO, None, HM),
    ("a id", MANY, "@/w", NO, None, HM),
    ("a id", MANY, "@", NO, None, HM),
    ("m-8", EIGHT, "@/w", NO, None, H),
    ("m-9", NINE, "@/w", NO, None, H),
    ("m-10", TEN, "@/w", NO, None, H),
    ("m-10", TEN, "@/dead", NO, ("@/w", "project_checkout"), H),
    # no evidence, under an anchor: read there, listed under its root
    ("m-4", ABS, None, NO, ("@/w", "home_checkout"), H),
    ("m-4", ABS, "@/dead", NO, ("@/w", "home_checkout"), H),
    ("m-4", REL, "@/dead", NO, ("@/w", "home_checkout"), H),
    ("m-4", REL, "@/w", NO, ("@/dead", "home_checkout"), H),
    ("m-4", REL, "@/w", NO, (None, "no_live_checkout"), H),
    ("m-4", ABS, "@/w", NO, (None, "no_live_checkout"), H),
    ("m-4", REL, None, NO, ("@/w", "project_checkout"), H),
    ("m-4", ABS, None, NO, ("@/w", "project_checkout"), H),
    ("m-4", REL, None, NO, ("@/w", "caller_checkout_same_project"), H),
    ("m-4", REL, None, NO, ("@/link", "checkout"), H),
    ("m-4", "See keep/a.py and gone/b.py.", None, NO, ("@/sp", "home_checkout"), H),
    ("m-4", MANY, None, NO, ("@/w", "home_checkout"), HM),
    ("m-4", REL, None, (False, True, False), ("@/w", "home_checkout"), H),
    # an anchor's root is read as given, where a worktree root must be live
    ("m-6", REL, None, NO, ("w", "home_checkout"), H),
    ("m-6", REL, None, NO, ("~/../w", "home_checkout"), H),
    ("m-6", REL, None, NO, ("@/w/src/..", "project_checkout"), H),
    # a user no one knows: nothing resolves and nothing is raised
    ("m-5", "See ~nosuchuser/x.py.", None, NO, None, H),
    ("m-5", REL, "~nosuchuser", NO, None, H),
    ("m-5", REL, None, NO, ("~nosuchuser/w", "home_checkout"), H),
    ("m-5", "See ~nosuchuser/x.py.", None, NO, ("@/w", "home_checkout"), H),
)


def _tree(scratch: str) -> str:
    root = os.path.join(os.path.realpath(scratch), "R")
    os.mkdir(root)
    _build(root)
    for kind, rel, text in EXTRA:
        path = os.path.join(root, rel)
        if kind == "d":
            os.mkdir(path)
        else:
            Path(path).write_text(text, encoding="utf-8", newline="")
    return root


def generate() -> dict[str, bytes]:
    tree = (*TREE, *EXTRA)
    rows: list[dict[str, Any]] = [{"k": "tree", "t": [list(e) for e in tree]}]
    with tempfile.TemporaryDirectory() as scratch:
        root = _tree(scratch)

        def at(s: str) -> str:
            return s.replace("@", root)

        for memory_id, body, origin, flags, spec, home in CASES:
            row: dict[str, Any] = {
                "k": "e",
                "id": memory_id,
                "body": body,
                "flags": list(flags),
                "home": home,
            }
            if origin is not None:
                row["origin"] = origin
            anchor = None
            if spec is not None:
                row["anchor"] = list(spec)
                anchor = va.ClaimAnchor(
                    root=None if spec[0] is None else at(spec[0]), rule=spec[1]
                )
            va._clear_skip_memo()
            o: dict[str, Any]
            with _host(root, at(home)):
                try:
                    hv._refuse_evidence_free_stamp(
                        memory_id,
                        at(body),
                        None if origin is None else at(origin),
                        attests_paths=flags[0],
                        attests_absence=flags[1],
                        declares_claims=flags[2],
                        anchor=anchor,
                    )
                    o = {"ok": None}
                except ValueError as exc:
                    o = {"err": str(exc).replace(root, "@")}
                except Exception as exc:  # noqa: BLE001 - the class is the outcome
                    o = {"raised": type(exc).__name__}
            va._clear_skip_memo()
            row["o"] = o
            rows.append(row)
    header = {"k": "header", "cases": len(rows)}
    return {"handlers_verify_evidence.jsonl": jsonl([header, *rows])}


HOMEA = ("@/w", "home_checkout")
STAND = ("@/w", "project_checkout")
OK, GONE = "@/w/src/ok.py", "@/w/src/gone.py"


def _u(
    paths: list[str] | None,
    stored: list[str] | None = None,
    *,
    targets: list[list[str | None]] | None = None,
    origin: str | None = None,
    anchor: tuple[str | None, str] | None = None,
    live: str | None = None,
    home: str = H,
) -> dict[str, Any]:
    row: dict[str, Any] = {
        "k": "u",
        "paths": paths,
        "stored": stored or [],
        "home": home,
    }
    for key, value in (("targets", targets), ("origin", origin), ("live", live)):
        if value is not None:
            row[key] = value
    if anchor is not None:
        row["anchor"] = list(anchor)
    return row


UNSEEN: tuple[dict[str, Any], ...] = (
    # a list passed: its entries are read, the stored ones are not
    _u([], [GONE]),
    _u([OK], [GONE]),
    _u([GONE]),
    _u([OK, GONE, "@/nowhere.py", OK]),
    _u(["@/w/lnk.py", "@/w/dangling.py", "@/link/src/ok.py", "@/w/src", "@/w/src/"]),
    _u(["~/notes.md", "~/absent.md", "$HOME/notes.md", "${HOME}/absent.md"]),
    _u(["~/src/ok.py", "~/src/gone.py"], home="@/w"),
    _u(["", " ", " " + OK + " ", "\t" + GONE + "\n"]),
    _u(["src/ok.py", "src/gone.py", "docs/guide.md"]),
    _u(["src/ok.py", "src/gone.py", "docs/guide.md"], live="@/w"),
    _u(["src/ok.py", "src/gone.py"], live="@/link"),
    _u(["src/ok.py", "src/gone.py"], live="@/dead"),
    _u(["src/ok.py", "src/gone.py"], live="w"),
    _u(["src/ok.py", "src/gone.py"], origin="@/w"),
    _u(
        ["./src/ok.py", "src/../src/ok.py", "../w/src/ok.py", "../nowhere.py"],
        live="@/w",
    ),
    _u(["<path>", "path/to/file.py", "...", "src/ok.py:12", "`src/ok.py`"], live="@/w"),
    _u(
        ["keep/a.py", "gone/b.py", "gone/c.py", "keep/deleted.py", "nope.py"],
        live="@/sp",
    ),
    _u(["@/sp/keep/a.py", "@/sp/gone/b.py", "@/sp/keep/deleted.py"]),
    # a list passed, under an anchor
    _u(["src/ok.py", "src/gone.py", OK, GONE], anchor=HOMEA),
    _u(["src/ok.py", "src/gone.py", OK, GONE], anchor=HOMEA, live="@/dead"),
    _u(["src/ok.py", "src/gone.py", OK, GONE], anchor=STAND),
    _u(
        ["src/ok.py", "src/gone.py", OK, GONE],
        anchor=("@/w", "caller_checkout_same_project"),
    ),
    _u(["src/ok.py", "src/gone.py", OK, GONE], anchor=(None, "no_live_checkout")),
    _u(["src/ok.py", "src/gone.py", OK, GONE], anchor=("@/dead", "home_checkout")),
    _u(["src/ok.py", "src/gone.py"], anchor=("@/link", "checkout")),
    _u(["keep/a.py", "gone/b.py", "keep/deleted.py"], anchor=("@/sp", "home_checkout")),
    _u(
        ["keep/a.py", "gone/b.py", "keep/deleted.py"],
        anchor=("@/sp", "project_checkout"),
    ),
    # no list passed: the stored entries, as the record holds them
    _u(None),
    _u(None, []),
    _u(None, [OK]),
    _u(None, [OK, GONE]),
    _u(None, ["src/ok.py", "src/gone.py"]),
    _u(None, ["src/ok.py", "src/gone.py"], origin="@/w"),
    _u(None, ["src/ok.py", "src/gone.py"], origin="@/link"),
    _u(None, ["src/ok.py", "src/gone.py"], origin="@/dead"),
    _u(None, ["src/ok.py", "src/gone.py"], origin="w"),
    _u(None, ["src/ok.py", "src/gone.py"], origin="@/dead", live="@/w"),
    _u(
        None,
        ["src/ok.py:12", "src/gone.py#L3", "`docs/guide.md`", "see src/ok.py"],
        origin="@/w",
    ),
    _u(None, [GONE], targets=[["a", OK], ["b", None]], origin="@/w"),
    _u(
        None,
        [OK],
        targets=[["a", GONE], ["b", None], ["c", "src/gone.py"]],
        origin="@/w",
    ),
    _u(None, [GONE], targets=[], origin="@/w"),
    _u(None, [GONE], targets=[["a", None]], origin="@/w"),
    _u(
        None,
        ["src/ok.py:12"],
        targets=[["a", "src/ok.py:12"], ["b", "src/ok.py"]],
        origin="@/w",
    ),
    _u(None, ["keep/a.py", "gone/b.py", "keep/deleted.py"], origin="@/sp"),
    # no list passed, under an anchor
    _u(None, ["src/ok.py", "src/gone.py", OK, GONE], anchor=HOMEA),
    _u(None, ["src/ok.py", "src/gone.py", OK, GONE], anchor=HOMEA, origin="@/dead"),
    _u(None, ["src/ok.py", "src/gone.py", OK, GONE], anchor=STAND),
    _u(None, ["src/ok.py", "src/gone.py", OK, GONE], anchor=(None, "no_live_checkout")),
    _u(
        None,
        ["src/ok.py", "src/gone.py"],
        anchor=("@/w", "caller_checkout_same_project"),
    ),
    _u(
        None,
        ["src/ok.py", "src/gone.py", GONE],
        anchor=("@/w", "caller_checkout_same_project"),
    ),
    _u(
        None,
        ["src/ok.py", "src/gone.py"],
        anchor=("@/dead", "home_checkout"),
        origin="@/w",
    ),
    _u(
        None,
        ["keep/a.py", "gone/b.py", "keep/deleted.py"],
        anchor=("@/sp", "home_checkout"),
    ),
    _u(None, [GONE], targets=[["a", "src/gone.py"], ["b", OK]], anchor=HOMEA),
    # a user no one knows
    _u(["~nosuchuser/x.py"]),
    _u(["src/ok.py"], live="~nosuchuser"),
    _u(["src/ok.py"], anchor=("~nosuchuser/w", "home_checkout")),
    _u(None, ["~nosuchuser/x.py", OK]),
    _u(None, ["src/ok.py"], origin="~nosuchuser"),
    _u(None, ["src/x.py"], anchor=("~nosuchuser/w", "project_checkout")),
)


def generate_unseen() -> dict[str, bytes]:
    tree = (*TREE, *EXTRA)
    rows: list[dict[str, Any]] = [{"k": "tree", "t": [list(e) for e in tree]}]
    with tempfile.TemporaryDirectory() as scratch:
        root = _tree(scratch)

        def at(s: str | None) -> Any:
            return None if s is None else s.replace("@", root)

        for case in UNSEEN:
            targets = case.get("targets")
            snapshot = SimpleNamespace(
                verified_paths=tuple(at(p) for p in case["stored"]),
                verified_path_targets=None
                if targets is None
                else {key: at(target) for key, target in targets},
            )
            anchor = None
            if "anchor" in case:
                aroot, rule = case["anchor"]
                anchor = va.ClaimAnchor(root=at(aroot), rule=rule)
            paths = case["paths"]
            va._clear_skip_memo()
            o: dict[str, Any]
            with _host(root, at(case["home"])):
                try:
                    hv._refuse_unseen_attestations(
                        None if paths is None else LiteralPaths(at(p) for p in paths),
                        cast(Any, snapshot),
                        at(case.get("origin")),
                        anchor,
                        at(case.get("live")),
                    )
                    o = {"ok": None}
                except ValueError as exc:
                    o = {"err": str(exc).replace(root, "@")}
                except Exception as exc:  # noqa: BLE001 - the class is the outcome
                    o = {"raised": type(exc).__name__}
            va._clear_skip_memo()
            rows.append({**case, "o": o})
    header = {"k": "header", "cases": len(rows)}
    return {"handlers_verify_unseen.jsonl": jsonl([header, *rows])}
