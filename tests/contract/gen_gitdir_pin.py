"""Fixtures: the write side of the pin records (``gitdir_pin.jsonl``,
``gitdir_pin_write_posix.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/gitdir_pin.rs``: `_name`, `put`
(with `_create` and `_create_in_place`) and `writable`.

``gitdir_pin.jsonl`` (every platform). Rows by ``k``:

- ``name``: `_name` of a stat result with ``dev`` and ``ino`` (decimal
  text), answering ``r``;
- ``names``: `_name` over a sweep, as a digest: for each device of
  ``devs`` in order, ``per`` inodes ``x_k >> (k % 64)``, where ``x_0`` is 0
  and ``x_{k+1} = (x_k * 6364136223846793005 + 1442695040888963407) mod
  2**64``; ``sha256`` of the names, each followed by a line feed;
- ``body``: the bytes `put` writes for ``git_dir`` and ``tree`` (each a
  ``str``, as `_common.text_field` spells it: ``*_cps`` where it holds a
  surrogate), the file system held off (`_create` takes the bytes):
  ``r`` the body as text, ``r_hex`` its bytes in hex where it holds a
  backslash;
- ``writable``: stated difference D1. ``dirs`` are folders with their
  modes (a folder above them not listed has mode 0755), ``links`` (where
  present) symbolic links with their absolute targets, a path of
  ``path_max`` bytes or more is ENAMETOOLONG, the state directory is
  ``state``; ``r`` is the answer where a stat that fails with ENOENT,
  ENOTDIR, EBADF, ELOOP (on Windows also the codes 21, 123 and 1921,
  which no row here reaches) or a ValueError reads as nothing there and the
  walk goes on, and any other error (EACCES, ENAMETOOLONG) ends it with
  False (`_d1_writable`). 3.11 to 3.13 raise that error out of
  `writable`; 3.14 walks on past it and answers from a folder above
  (``reference_by_python``). The reference is not asked: its answer
  follows the release.

``gitdir_pin_write_posix.jsonl`` (POSIX only: modes, links and the C
library's errors). Each row lays out a tree in a scratch folder ``R``:
``gits`` (folders, mode 0755, the git directories), then ``pre`` in
order: ``["d", rel, mode]``, ``["f", rel, text, mode]`` (with a fifth
item, the file padded with spaces to that many bytes), ``["l", rel,
target]``. ``<root>`` in a text stands for ``R``, and ``<pin:x>`` in a
path for `_name` of ``R/x``'s stat. ``state`` is the state directory
under ``R``. ``do`` is ``put`` (``git``, ``tree``; with ``prev`` the
record `recorded` finds first is ``previous``, and with ``swap`` the git
directory is then renamed to ``R/<swap>`` and made again, another
object, before the put; ``refuse`` ``link`` makes ``os.link`` raise
EPERM; with ``text`` the native build is given the paths as text, and
``git`` and ``tree`` are spelled by `_common.text_field`: ``*_cps`` where
they hold a surrogate) or ``writable``. ``r`` is the answer and, for a put, ``files``
every entry under ``R`` but the git directories (``swap`` among them),
sorted:
``[rel, kind, mode, text]`` (``d``, ``f`` or ``l``; the mode in octal;
a file's text or a link's target). Rows that read modes the superuser
passes are made only where the process is not the superuser.
"""

from __future__ import annotations

import contextlib
import errno
import hashlib
import os
import stat
import tempfile
import types
from collections.abc import Iterator
from pathlib import Path, PurePosixPath
from typing import Any
from unittest import mock

from bettermemory import gitdir_pin

from ._common import jsonl, text_field

STATED_DIFFERENCES = {
    "D1": (
        "writable: a candidate whose stat fails with an error other than ENOENT, "
        "ENOTDIR, EBADF, ELOOP, the Windows codes 21, 123 and 1921, or a "
        "ValueError answers False; 3.11 to 3.13 raise it, 3.14 walks on and "
        "answers from a folder above"
    ),
}

DEVS = [
    0,
    1,
    2**31 - 1,
    2**31,
    2**32 - 1,
    2**32,
    2**63 - 1,
    2**63,
    2**64 - 2,
    2**64 - 1,
    16777220,
    16777234,
]
PER = 500
_MUL = 6364136223846793005
_ADD = 1442695040888963407
_MASK = 2**64 - 1


def _name(dev: int, ino: int) -> str:
    return gitdir_pin._name(types.SimpleNamespace(st_dev=dev, st_ino=ino))  # type: ignore[arg-type]


def _sweep() -> Iterator[tuple[int, int]]:
    for dev in DEVS:
        x = 0
        for k in range(PER):
            yield dev, x >> (k % 64)
            x = (x * _MUL + _ADD) & _MASK


def _body(git_dir: str, tree: str) -> bytes:
    taken: list[bytes] = []

    def create(target: Path, data: bytes) -> bool:
        taken.append(data)
        return True

    fake = types.SimpleNamespace(st_dev=1, st_ino=2)
    with (
        mock.patch.object(gitdir_pin, "pins_dir", return_value=Path("/pins")),
        mock.patch.object(gitdir_pin, "ensure_owner_only_dir"),
        mock.patch.object(gitdir_pin, "_create", side_effect=create),
        mock.patch("os.stat", return_value=fake),
    ):
        assert gitdir_pin.put(git_dir, tree) is True
    return taken[0]


BODIES = [
    ("/r/.git", "/r"),
    ("/srv/sep.git", "/srv/w\u00e9rk"),
    ("/g\udcff\udc80", "/t\udce9"),
    ('/q"uote', "/back\\slash"),
    ("/tab\there", "/nul\x00del\x7f"),
    ("/emoji\U0001f600", "/\u4e2d\u6587"),
    ("/line\nfeed", "/\u2028\u2029"),
    ("", "relative"),
    # A text spelled by its bytes' escapes keeps that spelling: the
    # reference writes the `str` it is given, not the decoding of its
    # bytes (`location._earlier_tree` hands such a view's text to `put`).
    ("/sep.git", "/\udcc3\udca9"),
    ("/g\udcc3\udca9.git", "/w\udce2\udc82\udcac"),
    # A tree that does not encode is written as it is.
    ("/sep.git", "/t\ud800"),
]


# The stat errors every release's `Path.exists` reads as nothing there
# (`pathlib._abc._IGNORED_ERRNOS`); a ValueError is read so too.
_ABSENT = {"ENOENT", "ENOTDIR", "EBADF", "ELOOP"}


def _d1_stat(
    dirs: dict[str, int], links: dict[str, str], path: str, path_max: int
) -> tuple[str | None, str]:
    """A stat of `path` in the tree, links followed: the errno name where it
    fails (None where not) and the folder it reached. Looking a name up
    needs search permission on the folder that holds it (EACCES)."""

    def mode(folder: str) -> int:
        return dirs.get(folder, 0o755)

    def exists(folder: str) -> bool:
        return folder == "/" or any(
            d == folder or d.startswith(folder + "/") for d in [*dirs, *links]
        )

    if len(path.encode()) >= path_max:
        return "ENAMETOOLONG", path
    parts = [p for p in path.split("/") if p]
    at = "/"
    hops = 0
    while parts:
        part = parts.pop(0)
        if not mode(at) & stat.S_IXUSR:
            return "EACCES", at
        here = at.rstrip("/") + "/" + part
        if here in links:
            hops += 1
            if hops > 32:
                return "ELOOP", here
            parts = [p for p in links[here].split("/") if p] + parts
            at = "/"
            continue
        if not exists(here):
            return "ENOENT", here
        at = here
    return None, at


def _walk(
    dirs: dict[str, int],
    links: dict[str, str],
    state: str,
    path_max: int,
    *,
    walk_on: bool,
) -> bool:
    """`writable`'s walk over the tree: the first candidate that stats
    answers whether it takes writes and searches; a stat that fails with
    an errno of `_ABSENT` walks on, and any other error walks on where
    `walk_on` and answers False where not."""
    pins = state + "/" + gitdir_pin.PINS_DIR
    for candidate in [pins, *(str(p) for p in PurePosixPath(pins).parents)]:
        error, reached = _d1_stat(dirs, links, candidate, path_max)
        if error is None:
            m = dirs.get(reached, 0o755)
            return bool(m & stat.S_IWUSR and m & stat.S_IXUSR)
        if error not in _ABSENT and not walk_on:
            return False
    return False


def _d1_writable(
    dirs: dict[str, int], links: dict[str, str], state: str, path_max: int
) -> bool:
    """`writable` as this build answers (D1): a stat that fails with an
    errno of `_ABSENT` reads as nothing there and the walk goes on; any
    other error (EACCES under a folder without search permission,
    ENAMETOOLONG at `path_max` bytes or more) answers False, since no
    record can be written below that folder. A folder not listed but above
    a listed one has mode 0755."""
    return _walk(dirs, links, state, path_max, walk_on=False)


def _py314_writable(
    dirs: dict[str, int], links: dict[str, str], state: str, path_max: int
) -> bool:
    """The reference under CPython 3.14, whose `Path.exists` reads every
    OSError as nothing there: the walk goes on past any failed stat."""
    return _walk(dirs, links, state, path_max, walk_on=True)


_LONG = "/s/" + "/".join(["d" * 240] * 4) + "/" + "e" * 33
D1_TREES: list[tuple[dict[str, int], dict[str, str], str, int, str]] = [
    ({"/s": 0o600, "/s/state": 0o700}, {}, "/s/state", 1024, "PermissionError"),
    ({"/s": 0o700, "/s/state": 0o600}, {}, "/s/state", 1024, "PermissionError"),
    (
        {"/s": 0o700, "/s/state": 0o600, "/s/state/gitdir-pins": 0o700},
        {},
        "/s/state",
        1024,
        "PermissionError",
    ),
    # The records' folder's path is past PATH_MAX and its state
    # directory's is not: ENAMETOOLONG, so no record can be written there
    # (3.14 answers True from the state directory).
    ({_LONG: 0o700}, {}, _LONG, 1010, "OSError"),
    # The state directory reached through a link into a folder without
    # search permission: EACCES at the first candidate (3.14 walks up to
    # `/s` and answers True).
    (
        {"/s": 0o700, "/r": 0o600, "/r/x": 0o700, "/r/x/state": 0o700},
        {"/s/link": "/r/x"},
        "/s/link/state",
        1024,
        "PermissionError",
    ),
]


def _reference_by_python(raised: str, py314: bool) -> dict[str, Any]:
    """The reference's answer by release: 3.11 to 3.13 raise the stat's
    error out of `writable`; 3.14 walks on past it and answers from a
    folder above (`_py314_writable`)."""
    return {"3.11": raised, "3.12": raised, "3.13": raised, "3.14": py314}


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = []
    edges = [
        (0, 0),
        (0, 2**64 - 1),
        (2**64 - 1, 0),
        (2**64 - 1, 2**64 - 1),
        (16777230, 12345678),
        (2**32, 2**63),
    ]
    for dev, ino in edges:
        rows.append(
            {"k": "name", "dev": str(dev), "ino": str(ino), "r": _name(dev, ino)}
        )
    digest = hashlib.sha256()
    count = 0
    for dev, ino in _sweep():
        digest.update(_name(dev, ino).encode("ascii") + b"\n")
        count += 1
    rows.append(
        {
            "k": "names",
            "devs": [str(d) for d in DEVS],
            "per": PER,
            "count": count,
            "sha256": digest.hexdigest(),
        }
    )
    for git_dir, tree in BODIES:
        row: dict[str, Any] = {"k": "body", **text_field("git_dir", git_dir)}
        row.update(text_field("tree", tree))
        data = _body(git_dir, tree)
        # A backslash doubled by the body's JSON and again by the line's
        # reads to the host-fact guard as a UNC prefix: such a body is hex.
        if b"\\\\" in data:
            row["r_hex"] = data.hex()
        else:
            row["r"] = data.decode("ascii")
        rows.append(row)
    for dirs, links, state, path_max, raised in D1_TREES:
        row = {
            "k": "writable",
            "dirs": [[p, f"{m:o}"] for p, m in dirs.items()],
            "state": state,
            "path_max": path_max,
            "r": _d1_writable(dirs, links, state, path_max),
            "reference_by_python": _reference_by_python(
                raised, _py314_writable(dirs, links, state, path_max)
            ),
            "difference": "D1",
        }
        if links:
            row["links"] = [[p, t] for p, t in links.items()]
        rows.append(row)
    header = {
        "fixture": "gitdir_pin",
        "count": len(rows),
        "stated_differences": STATED_DIFFERENCES,
    }
    return {"gitdir_pin.jsonl": jsonl([header, *rows])}


RECORD_OTHER = '{"format": 1, "git_dir": "<root>/g", "tree": "<root>/other"}\n'
PINS = "state/gitdir-pins"
PIN = PINS + "/<pin:g>"


def _put(n: str, **kw: Any) -> dict[str, Any]:
    case = {
        "n": n,
        "do": "put",
        "gits": ["g"],
        "state": "state",
        "git": "g",
        "tree": "t",
    }
    case.update(kw)
    return case


def _writable(n: str, **kw: Any) -> dict[str, Any]:
    case = {"n": n, "do": "writable", "gits": [], "state": "state"}
    case.update(kw)
    return case


def _posix_cases() -> list[dict[str, Any]]:
    return [
        _put("first record"),
        _put("first record, state and parents absent", state="a/b/state"),
        _put("first record, state present", pre=[["d", "state", "755"]]),
        _put("tree past ASCII", tree="caf\u00e9"),
        _put(
            "a record standing",
            pre=[["d", PINS, "700"], ["f", PIN, RECORD_OTHER, "600"]],
        ),
        _put(
            "a non-record replaced", pre=[["d", PINS, "700"], ["f", PIN, "junk", "644"]]
        ),
        _put(
            "an empty object replaced",
            pre=[["d", PINS, "700"], ["f", PIN, "{}", "600"]],
        ),
        _put("a folder at the name", pre=[["d", PINS, "700"], ["d", PIN, "755"]]),
        _put(
            "a dangling link at the name",
            pre=[["d", PINS, "700"], ["l", PIN, "nowhere"]],
        ),
        _put(
            "previous overwritten",
            pre=[["d", PINS, "700"], ["f", PIN, RECORD_OTHER, "644"]],
            prev=True,
        ),
        # The previous record's own file is written, not the name the git
        # directory's object has now.
        _put(
            "previous overwritten, the git directory made again",
            pre=[["d", PINS, "700"], ["f", PIN, RECORD_OTHER, "600"]],
            prev=True,
            swap="h",
        ),
        # A record padded to one byte past `_MAX_BYTES`: read whole, it is
        # past the bound and no record, so it is replaced.
        _put(
            "a record past the read bound replaced",
            pre=[["d", PINS, "700"], ["f", PIN, RECORD_OTHER, "600", (1 << 16) + 1]],
        ),
        _put("git directory missing", git="missing"),
        # The paths as text (`location._earlier_tree`'s tree): a text
        # spelled by its bytes' escapes keeps that spelling in the record,
        # a tree that does not encode is written as it is, and a git
        # directory that does not encode makes the records' folder and
        # writes nothing (`os.stat` raises ValueError).
        _put("tree spelled by escapes", tree="\udcc3\udca9", text=True),
        _put(
            "previous overwritten, tree spelled by escapes",
            pre=[["d", PINS, "700"], ["f", PIN, RECORD_OTHER, "600"]],
            prev=True,
            tree="\udcc3\udca9",
            text=True,
        ),
        _put("tree that does not encode", tree="t\ud800", text=True),
        _put("git directory that does not encode", git="g\ud800", text=True),
        _put(
            "records folder a file",
            pre=[["d", "state", "700"], ["f", PINS, "x", "600"]],
        ),
        _put(
            "records folder a dangling link",
            pre=[["d", "state", "700"], ["l", PINS, "nowhere"]],
        ),
        _put("records folder group-readable", pre=[["d", PINS, "755"]]),
        _put("state refuses the write", pre=[["d", "state", "555"]], nonroot=True),
        _put("records folder read-only", pre=[["d", PINS, "500"]], nonroot=True),
        _put("link refused, exclusive create", refuse="link"),
        _put(
            "link refused, a non-record there",
            refuse="link",
            pre=[["d", PINS, "700"], ["f", PIN, "junk", "600"]],
        ),
        _put(
            "link refused, a record there",
            refuse="link",
            pre=[["d", PINS, "700"], ["f", PIN, RECORD_OTHER, "600"]],
        ),
        _writable("records folder present", pre=[["d", PINS, "700"]]),
        _writable("state present, records folder absent", pre=[["d", "state", "700"]]),
        _writable("state absent", state="none/state"),
        _writable(
            "state a file", state="statefile", pre=[["f", "statefile", "x", "600"]]
        ),
        _writable(
            "records folder a dangling link",
            pre=[["d", "state", "700"], ["l", PINS, "nowhere"]],
        ),
        _writable("records folder write and search only", pre=[["d", PINS, "300"]]),
        _writable("state read-only", pre=[["d", "state", "555"]], nonroot=True),
        _writable("records folder read-only", pre=[["d", PINS, "500"]], nonroot=True),
    ]


def _at(root: Path, rel: str, gits: list[str]) -> Path:
    for g in gits:
        rel = rel.replace(f"<pin:{g}>", gitdir_pin._name(os.stat(root / g)))
    return root / rel


def _listing(root: Path, gits: list[str]) -> list[list[Any]]:
    names = {
        gitdir_pin._name(os.stat(root / g)): f"<pin:{g}>"
        for g in gits
        if (root / g).exists()
    }
    out: list[list[Any]] = []

    def walk(folder: Path, rel: str) -> None:
        for entry in sorted(os.listdir(folder)):
            path = folder / entry
            shown = names.get(entry, entry)
            sub = f"{rel}/{shown}" if rel else shown
            if not rel and entry in gits:
                continue
            st = os.lstat(path)
            mode = f"{stat.S_IMODE(st.st_mode):o}"
            if stat.S_ISLNK(st.st_mode):
                out.append([sub, "l", None, os.readlink(path)])
            elif stat.S_ISDIR(st.st_mode):
                out.append([sub, "d", mode, None])
                walk(path, sub)
            else:
                text = path.read_bytes().decode("ascii").replace(str(root), "<root>")
                out.append([sub, "f", mode, text])

    walk(root, "")
    return out


def _open_up(root: Path) -> None:
    for folder, dirs, _ in os.walk(root):
        for d in dirs:
            p = Path(folder) / d
            if not p.is_symlink():
                p.chmod(0o700)


def _run(case: dict[str, Any]) -> dict[str, Any]:
    row = dict(case)
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch)
        gits = case["gits"]
        for g in gits:
            (root / g).mkdir(mode=0o755)
        for action in case.get("pre", []):
            path = _at(root, action[1], gits)
            for above in reversed(path.relative_to(root).parents):
                if not (root / above).exists():
                    (root / above).mkdir()
                    (root / above).chmod(0o755)
            if action[0] == "d":
                path.mkdir()
                path.chmod(int(action[2], 8))
            elif action[0] == "f":
                data = action[2].replace("<root>", str(root)).encode("ascii")
                if len(action) > 4:
                    data = data.ljust(action[4], b" ")
                path.write_bytes(data)
                path.chmod(int(action[3], 8))
            else:
                path.symlink_to(action[2])
        pins = root / case["state"] / gitdir_pin.PINS_DIR
        with mock.patch.object(gitdir_pin, "pins_dir", return_value=pins):
            if case["do"] == "writable":
                row["r"] = gitdir_pin.writable()
            else:
                git = str(root / case["git"])
                previous = gitdir_pin.recorded(git) if case.get("prev") else None
                assert (previous is not None) == bool(case.get("prev"))
                if case.get("swap"):
                    (root / case["git"]).rename(root / case["swap"])
                    (root / case["git"]).mkdir(mode=0o755)
                    gits = [*gits, case["swap"]]
                refused = OSError(errno.EPERM, os.strerror(errno.EPERM))
                with (
                    mock.patch("os.link", side_effect=refused)
                    if case.get("refuse")
                    else contextlib.nullcontext()
                ):
                    row["r"] = gitdir_pin.put(git, str(root / case["tree"]), previous)
                row["files"] = _listing(root, gits)
        _open_up(root)
    for key in ("git", "tree"):
        if key in row:
            row.update(text_field(key, row.pop(key)))
    return row


def generate_posix() -> dict[str, bytes]:
    superuser = getattr(os, "geteuid")() == 0  # noqa: B009 - POSIX only
    rows = [_run(c) for c in _posix_cases() if not (c.get("nonroot") and superuser)]
    header = {"fixture": "gitdir_pin_write_posix", "count": len(rows)}
    return {"gitdir_pin_write_posix.jsonl": jsonl([header, *rows])}
