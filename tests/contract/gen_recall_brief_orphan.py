"""Fixtures: the orphan notice a session brief leads with
(``recall_brief_orphan_posix.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/recall_brief/orphan.rs``. This pins
it to `recall_brief`'s `orphan_notice`, and through it `_down_command`,
`_notice_path`, `_home_as_tilde`, `_NOTICE_PATH_CHARS`, `Path.home`,
`Path.resolve` and `shlex.quote`, over `Store.store_orphans`.

Each row works in a fresh scratch folder ``R``; ``@`` stands for ``R`` in
every path written and read. The generator builds the tree, saves the
orphan files beside the store folder, creates the store there with the
reference's `Store.create` (which records the orphans it finds in meta's
``created_after_orphans``), removes the orphans the row lists as gone,
and calls `orphan_notice` under the row's environment. A row:

- ``t``: the tree made first, each entry ``["d", rel]`` (a folder) or
  ``["l", rel, target]`` (a symbolic link);
- ``s`` (or ``s_cps``): the folder `Store.create` is given, under ``R``
  or, with ``rel``, as a relative path; the store file is
  ``memory.sqlite`` in it;
- ``o``: the orphan files saved beside the store before it is created
  (empty files), in the order made; ``rm``: those removed afterwards;
- ``meta``: what meta's ``created_after_orphans`` holds after the
  create (null for no row); ``meta_hex``: the bytes of a text that is not
  UTF-8 written over it by an UPDATE of that row (the reference's
  sqlite3 raises OperationalError reading it);
- ``home``: ``HOME`` (absent: unset); ``pw``: with ``HOME`` unset, what
  the patched ``pwd.getpwuid`` answers as ``pw_dir`` (null: KeyError);
- ``r`` (or ``r_cps``): the notice, or ``x``: the class raised. A raise
  is an outcome row: its message is the interpreter's or sqlite3's. A
  row of a stated difference (``difference``, named in the header's
  ``stated_differences``) holds this build's notice under ``r`` and the
  reference's answer under ``reference``: D1, no home at all, where the
  reference raises RuntimeError and this build shows the path without
  ``~`` (computed by `_d1_no_home`).

The header holds `_NOTICE_PATH_CHARS`, `shlex._find_unsafe`'s pattern
and flags, ``safe`` (every code point `shlex.quote` leaves unquoted,
from a sweep over all of them) and ``quote`` (`shlex.quote` over a few
texts). The working directory while a row runs is ``R``. The file is POSIX only:
paths are spelled by the host's `Path`, and its trees hold links. A row
whose notice is cut at `_NOTICE_PATH_CHARS` sets ``HOME`` to ``@``, so
the cut text does not depend on the length of the scratch folder's path.
"""

from __future__ import annotations

import os
import re
import shlex
import tempfile
from collections.abc import Iterator
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import recall_brief as rb
from bettermemory.store import Store

from ._common import jsonl, text_field
from .gen_fs_realpath import refuse_root

STORE = "memory.sqlite"


def orphan(stamp: str, n: int | None = None) -> str:
    return f"{STORE}.orphaned-{stamp}{'' if n is None else f'-{n}'}.sqlite"


O1 = orphan("20260101T000000Z")
O0 = orphan("20250101T000000Z")
O2 = orphan("20260101T000000Z", 2)


def _cases() -> Iterator[dict[str, Any]]:
    # No orphans: no row in meta, the empty notice.
    yield {"s": "s", "home": "@"}
    # One orphan, and three made out of order (the newest named).
    yield {"s": "s", "o": [O1], "home": "@"}
    yield {"s": "s", "o": [O2, O0, O1], "home": "@"}
    yield {"s": "s", "o": [O1, O2, O0], "home": "/"}
    # A listed orphan missing on disk: the newest gone, then all.
    yield {"s": "s", "o": [O2, O0, O1], "rm": [O2], "home": "@"}
    yield {"s": "s", "o": [O1, O0], "rm": [O1, O0], "home": "@"}
    # A file whose name is no orphan's is not listed.
    yield {"s": "s", "o": [O1, STORE + ".orphaned-.sqlite.x"], "home": "@"}
    # The home: the store folder itself, its parent, a folder holding
    # it two levels up, a sibling whose name starts with the home's, the
    # root, a trailing slash, the empty text, `//`, a relative one, a
    # home with `.` and doubled slashes.
    yield {"s": "s", "o": [O1], "home": "@/s"}
    yield {"s": "s", "o": [O1], "home": "@/s/"}
    yield {"t": [["d", "h/u"]], "s": "h/u/s", "o": [O1], "home": "@/h"}
    yield {"t": [["d", "h/user"]], "s": "h/user/s", "o": [O1], "home": "@/h/u"}
    yield {"t": [["d", "h/u"]], "s": "h/u", "o": [O1], "home": "@/h/u/s"}
    yield {"s": "s", "o": [O1], "home": "/"}
    yield {"s": "s", "o": [O1], "home": "@/"}
    yield {"s": "s", "o": [O1], "home": "@//"}
    yield {"s": "s", "o": [O1], "home": ""}
    yield {"s": "s", "o": [O1], "home": "//"}
    yield {"s": "s", "o": [O1], "home": "rel"}
    yield {"t": [["d", "h"]], "s": "h/s", "o": [O1], "home": "@//h/./"}
    # HOME unset: the user table's answer, then none (RuntimeError).
    yield {"s": "s", "o": [O1], "pw": "@"}
    yield {"s": "s", "o": [O1], "pw": "@/"}
    yield {"s": "s", "o": [O1], "pw": "/"}
    yield {"s": "s", "o": [O1], "pw": None}
    yield {"s": "s", "pw": None}
    # The cut: the notice path of 199, 200, 201 and 250 code points
    # (`~/` + the folder + `/memory.sqlite`), and one past it in non-ASCII.
    for size in (199, 200, 201, 250):
        rest = size - len("~/") - len("/" + STORE)
        folder = "d" * 120 + "/" + "e" * (rest - 121)
        yield {"t": [["d", "d" * 120]], "s": folder, "o": [O1], "home": "@"}
    folder = "\u00e9" * 60 + "/" + "\u00df" * 30 + "x" * 120
    yield {"t": [["d", "\u00e9" * 60]], "s": folder, "o": [O1], "home": "@"}
    # A store folder reached through a link: the notice keeps the link,
    # the command names the folder it resolves to; and a link to a folder
    # outside the home.
    yield {
        "t": [["d", "real"], ["l", "ln", "@/real"]],
        "s": "ln",
        "o": [O1],
        "home": "@",
    }
    yield {
        "t": [["d", "h"], ["d", "real"], ["l", "h/ln", "@/real"]],
        "s": "h/ln",
        "o": [O1],
        "home": "@/h",
    }
    # Folder names: one needing no quoting, and a space, a quote, `$`, a
    # non-ASCII letter (`\w` under re.ASCII does not take it), a tab, a
    # backslash, `~` and `!`; each under the home and, where it spells
    # the root, outside it.
    for name in (
        "ok_1.2@%+=:,-x",
        "a b",
        "it's",
        "$x",
        "\u00e9",
        "t\tb",
        "b\\s",
        "x~y",
        "x!y",
        "''",
    ):
        yield {"s": name, "o": [O1], "home": "@"}
        yield {"s": name, "o": [O1], "home": "/"}
    # A relative store path (the working directory is R): the notice
    # keeps it as given, the command names the folder it resolves to; and
    # the store in the working directory itself (its parent is `.`).
    yield {"s": "s", "o": [O1], "home": "@", "rel": True}
    yield {"s": ".", "o": [O1], "home": "@", "rel": True}
    yield {"s": ".", "o": [O1], "home": "/", "rel": True}
    # store_orphans raises: a text that is not UTF-8 (OperationalError).
    yield {"s": "s", "o": [O1], "meta_hex": "ff", "home": "@"}


#: `shlex.quote` over texts a port could get wrong.
QUOTED = [
    "",
    "'",
    "''",
    "a'b",
    "~",
    "~/x",
    "a",
    "-",
    "\u00e9",
    "\u0660",
    "_",
    "a\nb",
    " ",
]


#: `shlex._find_unsafe`'s pattern through 3.13. From 3.14 `shlex.quote`
#: tests a text against a table of the same safe characters and holds no
#: pattern; the header's ``safe`` sweep pins that the set is the same.
_UNSAFE = re.compile(r"[^\w@%+=:,./-]", re.ASCII)


def _unsafe() -> re.Pattern[str]:
    """The pattern `shlex.quote` searches for a character to quote."""
    find = getattr(shlex, "_find_unsafe", None)
    if find is None:
        return _UNSAFE
    pattern: re.Pattern[str] = find.__self__
    if (pattern.pattern, pattern.flags) != (_UNSAFE.pattern, _UNSAFE.flags):
        raise AssertionError(f"shlex quotes by another pattern: {pattern!r}")
    return pattern


def _safe() -> str:
    """Every code point `shlex.quote` leaves as it is, alone (the sweep
    over all 1,114,112; surrogates included)."""
    return "".join(c for c in map(chr, range(0x110000)) if shlex.quote(c) == c)


def _build(root: Path, case: dict[str, Any]) -> None:
    for entry in case.get("t", []):
        path = root / entry[1]
        if entry[0] == "d":
            path.mkdir(parents=True, exist_ok=True)
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            os.symlink(entry[2].replace("@", str(root)), path)
    folder = root / case["s"]
    folder.mkdir(parents=True, exist_ok=True)
    for name in case.get("o", []):
        (folder / name).write_bytes(b"")


class _Pw:
    def __init__(self, home: str) -> None:
        self.pw_dir = home


#: The differences this build states (README, "Unit recall_brief-3").
STATED_DIFFERENCES = {
    "D1": (
        "no home (HOME unset, no user-table entry): the notice shows the "
        "path without ~ where the reference raises RuntimeError"
    ),
}


def _d1_no_home(store: Store, environ: dict[str, str]) -> str:
    """D1: the notice with no home to write as ``~``. The reference's own
    notice under a home of ``/``, which its guard leaves every path
    under as it is."""
    with mock.patch.dict(os.environ, {**environ, "HOME": "/"}, clear=True):
        return rb.orphan_notice(store)


def _run(case: dict[str, Any], root: Path, keys: Path) -> dict[str, Any]:
    text = str(root)
    _build(root, case)
    os.chdir(root)
    folder = Path(case["s"]) if case.get("rel") else root / case["s"]
    store = Store.create(folder, keys_dir=keys)
    try:
        meta: dict[str, Any] = {}
        if "meta_hex" in case:
            store.conn.execute(
                "UPDATE meta SET value = CAST(? AS TEXT) WHERE key = ?",
                (bytes.fromhex(case["meta_hex"]), "created_after_orphans"),
            )
            store.conn.commit()
        else:
            row = store.conn.execute(
                "SELECT value FROM meta WHERE key = ?", ("created_after_orphans",)
            ).fetchone()
            meta["meta"] = None if row is None else row[0]
        for name in case.get("rm", []):
            (root / case["s"] / name).unlink()
        environ = {k: v for k, v in os.environ.items() if k != "HOME"}
        if "home" in case:
            environ["HOME"] = case["home"].replace("@", text)
        pw = case.get("pw")

        def getpwuid(uid: int) -> _Pw:
            if pw is None:
                raise KeyError(uid)
            return _Pw(pw.replace("@", text))

        with (
            mock.patch.dict(os.environ, environ, clear=True),
            mock.patch("pwd.getpwuid", getpwuid),
        ):
            try:
                notice = rb.orphan_notice(store)
            except RuntimeError:
                # `Path.home` found no home: D1.
                fixed = _d1_no_home(store, environ)
                return {
                    **meta,
                    **text_field("r", fixed.replace(text, "@")),
                    "reference": {"x": "RuntimeError"},
                    "difference": "D1",
                }
            except Exception as exc:  # noqa: BLE001 - the class is the answer
                return {**meta, "x": type(exc).__name__}
    finally:
        store.close()
    return {**meta, **text_field("r", notice.replace(text, "@"))}


def _row(case: dict[str, Any], answer: dict[str, Any]) -> dict[str, Any]:
    row: dict[str, Any] = {}
    for key in ("t", "o", "rm", "meta_hex", "home", "rel"):
        if key in case:
            row[key] = case[key]
    if "home" not in case:
        row["pw"] = case.get("pw")
    row.update(text_field("s", case["s"]))
    row.update(answer)
    return row


def _file() -> bytes:
    refuse_root()
    rows: list[dict[str, Any]] = []
    saved = os.getcwd()
    try:
        with tempfile.TemporaryDirectory() as raw:
            base = Path(os.path.realpath(raw))
            for i, case in enumerate(_cases()):
                root = base / f"r{i}"
                root.mkdir()
                rows.append(_row(case, _run(case, root, base / f"k{i}")))
    finally:
        os.chdir(saved)
    unsafe = _unsafe()
    header = {
        "fixture": "recall_brief_orphan_posix",
        "cases": len(rows),
        "chars": rb._NOTICE_PATH_CHARS,
        "store": STORE,
        "unsafe": unsafe.pattern,
        "unsafe_flags": unsafe.flags,
        "safe": _safe(),
        "quote": [[t, shlex.quote(t)] for t in QUOTED],
        "stated_differences": STATED_DIFFERENCES,
    }
    return jsonl([header, *rows])


def generate() -> dict[str, bytes]:
    return {"recall_brief_orphan_posix.jsonl": _file()}
