"""Fixtures: `location_git.RepositoryHistory` over the real object reader
(``repository_history_readers.jsonl``, ungated;
``repository_history_readers_posix.jsonl``, POSIX only; and
``repository_history_readers_platform.jsonl``, gated on the platform).

The native build reads them in
``native/crates/bettermemory-core/src/repository_history_readers.rs``:
the `Objects` impl of `gitobjects::files::ObjectReader` and the
`TallyHistory` impl of `RepositoryHistory`, which hands a reader's raise
back as the tally's error.

Each case builds a scratch tree under a root and makes
``RepositoryHistory(<root>/<c>)`` (``c`` is ``g`` unless the case names
another), whose reader is the reference's own `gitobjects.ObjectReader`.
Git is made unavailable (`location_git._git` answers None, as where git
cannot run) and each call made of it is recorded, so the reader alone
answers. A case whose ``git`` is ``spawn`` keeps the real git runner
instead; every id it hands to git is one the POSIX spawn refuses (a
lone surrogate `os.fsencode` cannot escape, or a NUL), so git never
starts (a guard raises before any other call reaches it). Every
object store is written by hand with `gen_gitobjects_reader`'s builders
(zlib streams of stored blocks, packs and version 2 indexes laid out
byte by byte), so no byte depends on the git or zlib release.

A case is:

- ``t``: the tree, as `gen_gitobjects_reader` spells it;
- ``c``: the common directory under the root, when it is not ``g``;
- ``s``: the steps, each ``[method, argument]``: ``holds`` and
  ``holds_objects`` take a list of ids, ``fingerprint``, ``parents`` and
  ``blobs`` one id. An id that holds a surrogate is written
  ``{"cps": [...]}``.

Each step answers in ``a``: a set as a sorted list, a fingerprint as text
or null, parents and blobs as a list, or ``{"raise": class, "message":
str(exc)}``. ``g`` lists the git calls made, each ``[args, stdin]`` (the
stdin as text, or null).

``repository_history_readers_posix.jsonl`` holds what Windows answers
otherwise: an alternates entry holding a NUL (ValueError of `os.lstat`
inside `posixpath.realpath`, where `ntpath.realpath` in non-strict mode
answers the path and `os.path.isdir` False, so Windows raises nothing),
and commits handed to git where the reader is incomplete: one holding a
lone surrogate (UnicodeEncodeError of `os.fsencode` in the POSIX spawn,
where Windows' `CreateProcessW` takes the text and git answers nothing)
and one holding a NUL (ValueError "embedded null byte" of
`PyUnicode_FSConverter`, where Windows' `_winapi.CreateProcess` raises
ValueError "embedded null character").
``repository_history_readers_platform.jsonl`` holds `FileIO.seek` of an
offset of 2**63: OverflowError worded by the C conversion the platform's
off_t takes (`long` on Linux and macOS, `long long` on Windows). Neither
text follows the Python release: 3.11, 3.12, 3.13 and 3.14 word both
alike.

The ungated file holds one stated difference, D1: a common directory
holding a NUL raises `os.stat`'s ValueError in the reference and
`os.lstat`'s text in this build (`_d1_lstat_text`).
"""

from __future__ import annotations

import os
import sys
import tempfile
from typing import Any
from unittest import mock

from bettermemory import gitfile_rule, gitobjects, location_git

from ._common import has_surrogate, jsonl
from .gen_gitobjects_files import _abs
from .gen_gitobjects_reader import (
    BASE,
    _build,
    _commit,
    _deflate,
    _delta,
    _f,
    _loose,
    _name,
    _obj,
    _Pack,
    _packed,
    _size_varint,
    _tree_body,
)
from .gen_store_files import host_fact


def _ambiguous() -> tuple[bytes, bytes]:
    """The first two blobs ``amb <n>`` whose names share four hex
    characters, found by counting up from 0."""
    seen: dict[str, bytes] = {}
    n = 0
    while True:
        body = f"amb {n}\n".encode()
        head = _name("blob", body).hex()[:4]
        if head in seen:
            return seen[head], body
        seen[head] = body
        n += 1


def _arg(value: str) -> Any:
    return {"cps": [ord(c) for c in value]} if has_surrogate(value) else value


def _args(values: list[str]) -> list[Any]:
    return [_arg(v) for v in values]


def _unarg(value: Any) -> str:
    return "".join(chr(c) for c in value["cps"]) if isinstance(value, dict) else value


UNKNOWN = "0123456789abcdef0123456789abcdef01234567"
NON_HEX = "g" * 40


def _questions(commits: list[str], others: list[str], amb: str) -> list[list[Any]]:
    """The steps asked of every well-formed repository: holds and
    holds_objects over full, uppercase, abbreviated, ambiguous, unknown
    and malformed ids, then fingerprint and parents of each commit and of
    what is not one, then a commit holding a lone surrogate."""
    first, last = commits[0], commits[-1]
    ids = [
        *commits,
        last.upper(),
        first[:7],
        last[:7].upper(),
        *others,
        UNKNOWN,
        NON_HEX,
        first[:3],
        amb[:4],
        amb[:12],
        first + "0",
    ]
    odd = "\ud800" + last[1:]
    steps: list[list[Any]] = [
        ["holds", _args(ids)],
        ["holds_objects", _args(ids)],
        ["holds", []],
    ]
    for c in [*commits, last.upper(), last[:7], *others, UNKNOWN, NON_HEX]:
        steps.append(["fingerprint", _arg(c)])
        steps.append(["parents", _arg(c)])
    steps += [
        ["holds", _args([odd, "\udcff" * 40])],
        ["holds_objects", _args([odd])],
        ["fingerprint", _arg(odd)],
        ["parents", _arg(odd)],
    ]
    return steps


def _loose_case() -> dict[str, Any]:
    blob = b"hello, loose\n"
    tree = _tree_body(_name("blob", blob))
    t = _name("tree", tree)
    c1 = _commit(t, [], b"one\n")
    c2 = _commit(t, [_name("commit", c1)], b"two\n")
    c3 = _commit(t, [_name("commit", c2), _name("commit", c1)], b"merge\n")
    a1, a2 = _ambiguous()
    objects = [("blob", blob), ("tree", tree), ("commit", c1), ("commit", c2)]
    objects += [("commit", c3), ("blob", a1), ("blob", a2)]
    files = [_obj(*_loose(kind, body)) for kind, body in objects]
    commits = [_name("commit", c).hex() for c in (c1, c2, c3)]
    others = [_name("blob", blob).hex(), t.hex()]
    return {
        "name": "a loose repository",
        "t": [*BASE, *files],
        "s": _questions(commits, others, _name("blob", a1).hex()),
    }


def _packed_case() -> dict[str, Any]:
    p = _Pack()
    blob = b"hello, packed\n"
    p.whole("blob", blob)
    tree = _tree_body(_name("blob", blob))
    t = p.whole("tree", tree)
    c1 = _commit(t, [], b"first\n")
    one = p.whole("commit", c1)
    c2 = _commit(t, [one], b"second\n")
    # The second commit is a delta on the first: read through the chain.
    p.ofs("commit", p.at(one), _delta(c1, c2), c2)
    two = _name("commit", c2)
    c3 = _commit(t, [two, one], b"merge\n")
    three = p.whole("commit", c3)
    a1, a2 = _ambiguous()
    p.whole("blob", a1)
    p.whole("blob", a2)
    # An entry whose type code is 5: listed, never read.
    odd = _name("commit", b"code 5")
    p.raw(odd, _size_varint(5, 6) + _deflate(b"code 5"))
    commits = [x.hex() for x in (one, two, three)]
    others = [_name("blob", blob).hex(), t.hex(), odd.hex()]
    return {
        "name": "a packed repository",
        "t": [*BASE, *_packed(p)],
        "s": _questions(commits, others, _name("blob", a1).hex()),
    }


def _incomplete_case() -> dict[str, Any]:
    blob = b"hello, incomplete\n"
    tree = _tree_body(_name("blob", blob))
    t = _name("tree", tree)
    c1 = _commit(t, [], b"alone\n")
    one = _name("commit", c1).hex()
    return {
        "name": "an unreadable pack index beside loose objects, git unavailable",
        "t": [
            *BASE,
            _obj(*_loose("blob", blob)),
            _obj(*_loose("tree", tree)),
            _obj(*_loose("commit", c1)),
            _f("g/objects/pack/z.idx", b"\xfftOc\x00\x00\x00\x02"),
            _f("g/objects/pack/z.pack", b""),
        ],
        "s": [
            ["holds", [one, one[:7], UNKNOWN, UNKNOWN[:7]]],
            ["holds_objects", [one, t.hex(), UNKNOWN]],
            ["fingerprint", one],
            ["fingerprint", UNKNOWN],
            ["parents", one],
            ["parents", UNKNOWN],
        ],
    }


def _empty_case() -> dict[str, Any]:
    return {
        "name": "no objects directory",
        "t": [["d", "g"]],
        "s": [
            ["holds", [UNKNOWN, UNKNOWN[:7]]],
            ["holds_objects", [UNKNOWN]],
            ["fingerprint", UNKNOWN],
            ["parents", UNKNOWN],
        ],
    }


def _overflow_case() -> dict[str, Any]:
    p = _Pack()
    blob = b"hello, far\n"
    p.whole("blob", blob)
    t = p.whole("tree", _tree_body(_name("blob", blob)))
    near = p.whole("commit", _commit(t, [], b"near\n"))
    far = p.whole("commit", _commit(t, [near], b"far\n"))
    return {
        "name": "a commit listed at offset 2**63",
        "t": [*BASE, *_packed(p, large={far: 1 << 63})],
        "s": [
            ["holds", [far.hex(), near.hex()]],
            ["fingerprint", far.hex()],
            ["parents", far.hex()],
            ["parents", far.hex()],
            ["holds_objects", [far.hex()]],
            ["fingerprint", near.hex()],
            ["parents", near.hex()],
        ],
    }


def _unknown_format_case() -> dict[str, Any]:
    """An object format git dies on: `name_length` is None, so every id
    is an abbreviation to the reader and git is asked for them in the
    order given."""
    blob = b"hello, unknown format\n"
    tree = _tree_body(_name("blob", blob))
    t = _name("tree", tree)
    c1 = _commit(t, [], b"unknown\n")
    one = _name("commit", c1).hex()
    config = (
        b"[core]\n\trepositoryformatversion = 1\n"
        b"[extensions]\n\tobjectformat = sha512\n"
    )
    return {
        "name": "an object format git dies on, git unavailable",
        "t": [
            *BASE,
            _f("g/config", config),
            _obj(*_loose("blob", blob)),
            _obj(*_loose("tree", tree)),
            _obj(*_loose("commit", c1)),
        ],
        "s": [
            ["holds", [one[:7], one, UNKNOWN, one.upper()]],
            ["holds_objects", [UNKNOWN, one[:9]]],
            ["fingerprint", one],
            ["parents", one],
            ["blobs", one],
        ],
    }


def _padded_commit(tree: bytes, size: int) -> bytes:
    """A commit of `tree` whose message pads the body to `size` bytes."""
    head = _commit(tree, [], b"")
    return head + b"a" * (size - len(head) - 1) + b"\n"


def _padded_tree(blob: bytes, size: int) -> bytes:
    """A tree of one file entry naming `blob`, its name padding the body
    to `size` bytes."""
    return b"100644 " + b"n" * (size - 7 - 1 - len(blob)) + b"\x00" + blob


def _claimed_loose(kind: str, size: int, name: bytes) -> list[Any]:
    """A loose object `name` whose header claims `size` bytes and whose
    content stops after four."""
    data = _deflate(f"{kind} {size}\0".encode() + b"tiny")
    return _obj(f"{name.hex()[:2]}/{name.hex()[2:]}", data)


def _large_case() -> dict[str, Any]:
    """Sizes the defaults of `read`, `commit`, `tree` and `header` decide:
    commits of a few KiB loose and packed, a commit and a tree of exactly
    `_MAX_OBJECT_BYTES` and one byte more, and blobs whose headers claim
    2**64 bytes."""
    limit = gitobjects._MAX_OBJECT_BYTES
    blob = b"a blob long enough to count as a witness of its commit: " * 2
    b = _name("blob", blob)
    small = _tree_body(b)
    t = _name("tree", small)
    loose_kib = _commit(t, [], b"loose " + b"k" * 5000 + b"\n")
    at_limit = _padded_commit(t, limit)
    past_limit = _padded_commit(t, limit + 1)
    tree_at = _padded_tree(b, limit)
    tree_past = _padded_tree(b, limit + 1)
    on_tree_at = _commit(_name("tree", tree_at), [], b"tree at the limit\n")
    on_tree_past = _commit(_name("tree", tree_past), [], b"tree past it\n")
    huge_loose = _name("blob", b"claims 2**64, loose")
    huge_packed = _name("blob", b"claims 2**64, packed")
    wide = b"100644 l\x00" + huge_loose + b"100644 p\x00" + huge_packed
    w = _name("tree", wide)
    on_wide = _commit(w, [], b"wide headers\n")
    p = _Pack()
    packed_kib = _commit(t, [], b"packed " + b"q" * 6000 + b"\n")
    two = p.whole("commit", packed_kib)
    p.raw(huge_packed, _size_varint(3, 1 << 64) + _deflate(b"tiny"))
    objects = [("blob", blob), ("tree", small), ("commit", loose_kib)]
    objects += [("commit", at_limit), ("commit", past_limit)]
    objects += [("tree", tree_at), ("tree", tree_past)]
    objects += [("commit", on_tree_at), ("commit", on_tree_past)]
    objects += [("tree", wide), ("commit", on_wide)]
    files = [_obj(*_loose(kind, body)) for kind, body in objects]
    files.append(_claimed_loose("blob", 1 << 64, huge_loose))
    one = _name("commit", loose_kib).hex()
    steps: list[list[Any]] = []
    for c in [
        one,
        two.hex(),
        _name("commit", at_limit).hex(),
        _name("commit", past_limit).hex(),
        _name("commit", on_tree_at).hex(),
        _name("commit", on_tree_past).hex(),
        _name("commit", on_wide).hex(),
    ]:
        steps += [["fingerprint", c], ["parents", c], ["blobs", c]]
    steps.append(["holds", [one, two.hex(), huge_loose.hex(), huge_packed.hex()]])
    steps.append(["holds_objects", [huge_loose.hex(), huge_packed.hex()]])
    return {
        "name": "objects at and past the size limits",
        "t": [*BASE, *files, *_packed(p)],
        "s": steps,
    }


def _nul_common_case() -> dict[str, Any]:
    return {
        "name": "a common directory holding a NUL, git unavailable",
        "c": "g\x00x",
        "t": BASE,
        "s": [
            ["holds", [UNKNOWN, UNKNOWN[:7]]],
            ["holds", [UNKNOWN, UNKNOWN[:7]]],
            ["fingerprint", UNKNOWN],
            ["parents", UNKNOWN],
            ["holds_objects", [UNKNOWN]],
        ],
    }


def _refused_case() -> dict[str, Any]:
    """Commits `os.fsencode` refuses, asked where the reader is incomplete
    (no objects directory): `_commit_body` hands each to git, whose spawn
    raises before git starts."""
    odd = "\ud800" + "a" * 39
    run = "ab\udc80\ud800" + "c" * 36
    upper = "ABC\udbff" + "D" * 36
    dotted = "\u0130\udfff" + "e" * 38
    # A high and a low surrogate as two code points: one refused run.
    pair = "f" + chr(0xD800) + chr(0xDC80) + "f" * 37
    return {
        "name": "commits holding a lone surrogate, no objects directory",
        "git": "spawn",
        "t": [["d", "g"]],
        "s": [
            ["holds", _args([odd, run])],
            ["holds_objects", _args([odd])],
            ["fingerprint", _arg(odd)],
            ["parents", _arg(odd)],
            ["parents", _arg(odd)],
            ["fingerprint", _arg(run)],
            ["parents", _arg(upper)],
            ["fingerprint", _arg(dotted)],
            ["parents", _arg(pair)],
        ],
    }


def _nul_commit_case() -> dict[str, Any]:
    """Commits holding a NUL, asked where the reader is incomplete (no
    objects directory): the POSIX spawn encodes each argument whole, so a
    surrogate anywhere in it is refused first, and then refuses a NUL in
    the encoding."""
    nul = "0123456789abc\x00def0123456789abcdef01234567"
    upper = "ABC\x00" + "D" * 36
    # A surrogate after the NUL, and one before it: UnicodeEncodeError.
    after = "ab\x00c\ud800" + "d" * 35
    before = "ab\ud800c\x00" + "d" * 35
    # Escapable surrogates encode, so the NUL is refused.
    escaped = "\udc80\x00" + "e" * 38
    return {
        "name": "commits holding a NUL, no objects directory",
        "git": "spawn",
        "t": [["d", "g"]],
        "s": [
            ["holds", [nul, upper]],
            ["holds_objects", [nul]],
            ["fingerprint", nul],
            ["parents", nul],
            ["parents", nul],
            ["parents", upper],
            ["fingerprint", _arg(after)],
            ["parents", _arg(before)],
            ["fingerprint", _arg(escaped)],
        ],
    }


def _nul_case() -> dict[str, Any]:
    blob = b"hello, nul\n"
    return {
        "name": "an alternates entry holding a NUL",
        "t": [
            *BASE,
            ["d", "g/objects/info"],
            _f("g/objects/info/alternates", b"x\x00y\n"),
            _obj(*_loose("blob", blob)),
        ],
        "s": [
            ["holds", [_name("blob", blob).hex()]],
            ["holds", [_name("blob", blob).hex()]],
            ["fingerprint", _name("blob", blob).hex()],
            ["parents", UNKNOWN],
            ["holds_objects", [_name("blob", blob).hex()]],
        ],
    }


def _answer(history: location_git.RepositoryHistory, method: str, arg: Any) -> Any:
    try:
        if method in ("holds", "holds_objects"):
            return sorted(getattr(history, method)([_unarg(a) for a in arg]))
        if method == "fingerprint":
            return history.fingerprint(_unarg(arg))
        if method == "blobs":
            return list(history.blobs(_unarg(arg)))
        return list(history.parents(_unarg(arg)))
    except (ValueError, OverflowError, KeyError, IndexError) as exc:
        return {"raise": type(exc).__name__, "message": str(exc)}


def _refused(args: Any) -> bool:
    """Whether the POSIX spawn refuses one of `args`, as
    `PyUnicode_FSConverter` does: `os.fsencode` raises, or its bytes hold
    a NUL."""
    for a in args:
        try:
            if b"\x00" in os.fsencode(a):
                return True
        except UnicodeEncodeError:
            return True
    return False


def _run(case: dict[str, Any]) -> dict[str, Any]:
    calls: list[list[Any]] = []
    real = location_git._git

    def git(common: str, args: Any, stdin: bytes | None = None) -> bytes | None:
        if case.get("git") == "spawn":
            if not _refused(args):
                raise AssertionError(f"git would start: {args}")
            return real(common, args, stdin)
        calls.append([list(args), None if stdin is None else stdin.decode("ascii")])
        return None

    with tempfile.TemporaryDirectory() as tmp:
        root = os.fsencode(os.path.realpath(tmp))
        _build(root, case["t"])
        with (
            mock.patch.object(gitfile_rule, "_git_is_at_least", lambda r: (2, 54) >= r),
            mock.patch.object(gitfile_rule, "_reads_compat", lambda: True),
            mock.patch.object(location_git, "_git", git),
        ):
            common = os.fsdecode(_abs(root, case.get("c", "g")))
            history = location_git.RepositoryHistory(common)
            answers = [_answer(history, m, a) for m, a in case["s"]]
    return {**case, "a": answers, "g": calls}


#: The stated differences of ``repository_history_readers.jsonl``.
STATED_DIFFERENCES = {
    "D1": (
        "a common directory holding a NUL raises ValueError with os.lstat's "
        "text, where the reference raises it with os.stat's"
    ),
}

_STAT_NUL = "stat: embedded null character in path"


def _d1_lstat_text(answers: list[Any]) -> list[Any]:
    """D1: this build's answers where the reference raises `os.stat`'s
    ValueError out of `_object_format`: the same raise with `os.lstat`'s
    text, as the reader's `Fault` does not say which call raised."""
    return [
        {"raise": "ValueError", "message": "l" + _STAT_NUL}
        if a == {"raise": "ValueError", "message": _STAT_NUL}
        else a
        for a in answers
    ]


def _differs(
    row: dict[str, Any], difference: str, corrected: list[Any]
) -> dict[str, Any]:
    if corrected == row["a"]:
        raise AssertionError(f"{row['name']}: {difference} changes nothing")
    return {**row, "a": corrected, "reference": row["a"], "difference": difference}


def _file(name: str, rows: list[dict[str, Any]], **header: Any) -> dict[str, bytes]:
    data = jsonl([{"fixture": name, "cases": len(rows), **header}, *rows])
    if leak := host_fact(data):
        raise AssertionError(f"{name} holds a host fact: {leak}")
    return {f"{name}.jsonl": data}


def generate() -> dict[str, bytes]:
    rows = [
        _run(c)
        for c in [
            _loose_case(),
            _packed_case(),
            _incomplete_case(),
            _empty_case(),
            _unknown_format_case(),
            _large_case(),
        ]
    ]
    nul = _run(_nul_common_case())
    rows.append(_differs(nul, "D1", _d1_lstat_text(nul["a"])))
    return _file(
        "repository_history_readers", rows, stated_differences=STATED_DIFFERENCES
    )


def generate_posix() -> dict[str, bytes]:
    if sys.platform == "win32":
        return {}
    rows = [_run(_nul_case()), _run(_refused_case()), _run(_nul_commit_case())]
    return _file("repository_history_readers_posix", rows)


def generate_platform() -> dict[str, bytes]:
    return _file("repository_history_readers_platform", [_run(_overflow_case())])
