"""Fixtures: a capture's remotes read live, asking the git on PATH and
the branch where the reference asks them.

``location_remotes_live.jsonl`` (ungated): `gitsystem.Sources` values and
what the reference's readers make of each, the values the native
`location::remotes_live::remotes_sources` turns into the reads' input:
``sc`` `location_git._system_configs` with no variable set and ``sn``
with GIT_CONFIG_SYSTEM named, ``ip`` `gitconfig._interpolate` of a
``%(prefix)/`` path (``"overflow"`` where the prefix is not known),
``lt`` `_spellings`' ``version[:2] < KEEPS_SPACES_SINCE`` and ``al``
`gitsystem.is_at_least` of each release a reader asks. Versions with a
part past ``2**32`` show that saturating at ``u32::MAX`` answers as the
unbounded int. ``ok`` false where a path's bytes do not spell it (it does
not encode, or decodes to another text): the native build declines there.
Every text holding a surrogate is written as code points (``*_cps``).

``location_remotes_live_posix.jsonl`` (POSIX only: trees on disk and
`posixpath.realpath` in the local key): `location_git.read_remotes` with
`location.remote_key(u, base)` over scratch repositories, with
`gitsystem.sources` and `_git.run_git` (the branch) patched and every
call to each counted (``ns``, ``nb``; the format's own asks,
`gitfile_rule._git_is_at_least`, go through the same patched
`gitsystem.sources` and are counted with the rest), and `location_git.config_unchanged`
with ``stamp=False`` asked. No git binary runs. A raise is pinned by its
kind (``"r"``): a ValueError's subclass (UnicodeEncodeError from a path
that does not encode) is written ``ValueError``, as the native file
system answers it. Texts name the case's directory ``<scratch>``.
"""

from __future__ import annotations

import os
import shutil
import subprocess
from collections.abc import Iterator
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import _git as git_runner
from bettermemory import gitconfig, gitsystem, location, location_git
from bettermemory.git_read_budget import ReadDeadline

from . import _sandbox
from ._common import jsonl, text_field
from .gen_fs_realpath import refuse_root

#: The releases a reader compares the version with: `gitfile_rule`'s
#: worktreeConfig rule and extensions, `KEEPS_SPACES_SINCE`.
RELEASES = ((2, 42), (2, 44), (2, 45), (2, 48), (2, 54))
BIG = 2**32


def _texts(name: str, texts: list[str]) -> dict[str, Any]:
    return {name: [text_field("t", t) for t in texts]}


def _spells(text: str) -> bool:
    try:
        raw = text.encode("utf-8", "surrogateescape")
    except UnicodeEncodeError:
        return False
    return raw.decode("utf-8", "surrogateescape") == text


def _sources_row(
    own: tuple[str, ...] = (),
    system: str | None = None,
    prefix: str | None = None,
    version: tuple[int, int, int] | None = None,
    **flags: bool | None,
) -> dict[str, Any]:
    found = gitsystem.Sources(
        own=own,
        system=system,
        prefix=prefix,
        version=version,
        hasconfig=flags.get("hasconfig"),
        legacy=flags.get("legacy"),
        resets=flags.get("resets"),
        compat_differ=flags.get("compat_differ"),
    )
    row: dict[str, Any] = {
        "k": "so",
        **_texts("own", list(own)),
        "system": None if system is None else text_field("t", system),
        "prefix": None if prefix is None else text_field("t", prefix),
        "version": None if version is None else [str(p) for p in version],
        "flags": {k: flags.get(k) for k in ("hasconfig", "legacy", "resets")},
    }
    with mock.patch.dict(os.environ, {}, clear=True):
        row.update(_texts("sc", location_git._system_configs(sources=lambda: found)))
    with mock.patch.dict(os.environ, {"GIT_CONFIG_SYSTEM": "/named"}, clear=True):
        row.update(_texts("sn", location_git._system_configs(sources=lambda: found)))
    try:
        got = gitconfig._interpolate(
            "%(prefix)/etc/gitconfig", real_home=False, prefix=lambda: found.prefix
        )
        row["ip"] = None if got is None else text_field("t", got)
    except gitconfig._Overflow:
        row["ip"] = "overflow"
    row["lt"] = None if version is None else version[:2] < gitconfig.KEEPS_SPACES_SINCE
    with mock.patch.object(gitsystem, "sources", lambda **_k: found):
        row["al"] = [gitsystem.is_at_least(r) for r in RELEASES]
    paths = [*own, *(p for p in (system, prefix) if p is not None)]
    row["ok"] = all(_spells(p) for p in paths)
    return row


def _sources_rows() -> Iterator[dict[str, Any]]:
    yield _sources_row()
    yield _sources_row(
        ("/Library/Developer/CommandLineTools/usr/share/git-core/gitconfig",),
        "/etc/gitconfig",
        "/usr",
        (2, 54, 0),
        hasconfig=True,
        legacy=True,
        resets=True,
    )
    yield _sources_row(("/a", "/b"), "", gitconfig.AS_WRITTEN, (2, 39, 5))
    yield _sources_row((), "/etc/gitconfig", "", (2, 45, 0), hasconfig=False)
    yield _sources_row(("/opt/é/gitconfig", "/opt/\udcff/x"), "/s\udc80", "/p")
    # Paths whose bytes do not spell them: a high surrogate, two escapes
    # that decode as one character, a low surrogate below the escapes.
    yield _sources_row(("/a\ud800",))
    yield _sources_row(("/x/\udcc3\udca9",))
    yield _sources_row((), "/s\udc41")
    yield _sources_row((), None, "/p\ud83d")
    for version in (
        (2, 44, 9),
        (2, 45, 0),
        (2, BIG, 0),
        (BIG, 0, 0),
        (2, BIG - 1, 0),
        (1, 2**64, 7),
        (2, 41, 2**40),
        (2, 42, 0),
        (0, 0, 0),
        (3, 0, 0),
        (BIG * BIG, BIG * BIG, BIG * BIG),
    ):
        yield _sources_row(version=version)


def generate() -> dict[str, bytes]:
    rows = list(_sources_rows())
    header = {"fixture": "location_remotes_live", "cases": len(rows)}
    return {"location_remotes_live.jsonl": jsonl([header, *rows])}


# ---------------------------------------------------------------------------
# On disk (POSIX)
# ---------------------------------------------------------------------------

U = b"https://example.invalid/o/r"
REMOTE = b'[remote "origin"]\n\turl = ' + U + b"\n"
HEAD = b"ref: refs/heads/main\n"
#: The sources the git on PATH answers: ``@`` the case's directory.
SO: dict[str, Any] = {
    "own": [],
    "system": "@/etc/gitconfig",
    "prefix": "@",
    "hasconfig": True,
    "legacy": True,
    "resets": True,
    "version": [2, 54, 0],
}
RULE = b'[url "https://mirror.invalid/"]\n\tinsteadOf = https://example.invalid/\n'


def _cond(condition: str, path: str) -> bytes:
    return f'[includeIf "{condition}"]\n\tpath = {path}\n'.encode()


def case(
    config: bytes,
    *,
    files: dict[str, bytes] | None = None,
    head: bytes | None = HEAD,
    env: dict[str, str] | None = None,
    so: dict[str, Any] | str | None = None,
    ab: str | None = "main",
    base: str = "@/repo",
    kind: str = "rw",
    cs: list[str] | None = None,
) -> dict[str, Any]:
    tree = {"repo/.git/config": config, **(files or {})}
    if head is not None:
        tree["repo/.git/HEAD"] = head
    k: dict[str, Any] = {
        "env": {"HOME": "@/hm", **(env if env is not None else {})},
        "so": SO if so is None else so,
        "ab": ab,
        "base": text_field("t", base),
    }
    if cs is not None:
        k["cs"] = cs
    return {"k": kind, "f": {p: v.decode("utf-8") for p, v in tree.items()}, "in": k}


def _posix_cases() -> Iterator[dict[str, Any]]:
    nosys = {"GIT_CONFIG_NOSYSTEM": "1"}
    sys_rule = {"etc/gitconfig": RULE}
    # A remote under GIT_CONFIG_NOSYSTEM: nothing asks the sources, so a
    # raising ask still answers; the same with the system file read.
    yield case(REMOTE + RULE, env=nosys, so="PermissionError")
    yield case(REMOTE, files=sys_rule)
    yield case(REMOTE, files=sys_rule, so="PermissionError")
    # No remote: the machine is not read, the ask is not made.
    yield case(b"[core]\n\tbare = false\n", so="PermissionError")
    # An onbranch include the files do not settle (HEAD unreadable as a
    # ref): git is asked once, answering, naming another ref, raising.
    onbranch = _cond("onbranch:main", "inc")
    inc = {"repo/.git/inc": REMOTE}
    yield case(onbranch, files=inc, head=b"garbage\n", env=nosys)
    yield case(onbranch, files=inc, head=b"garbage\n", env=nosys, ab=None)
    yield case(onbranch, files=inc, head=b"garbage\n", env=nosys, ab="ReadDeadline")
    yield case(onbranch, files=inc, env=nosys, ab="ReadDeadline")
    # An own include under %(prefix)/ setting the remote: answering,
    # raising, and git's prefix not known.
    prefixed = b"[include]\n\tpath = %(prefix)/etc/inc\n"
    pinc = {"etc/inc": REMOTE}
    yield case(prefixed, files=pinc, env=nosys)
    yield case(prefixed, files=pinc, env=nosys, so="PermissionError")
    yield case(prefixed, files=pinc, env=nosys, so={**SO, "prefix": None})
    # A gitdir: pattern under %(prefix)/.
    yield case(
        REMOTE + _cond("gitdir:%(prefix)/repo/.git", "inc"), files=inc, env=nosys
    )
    # hasconfig with and without a remote, answering and raising, and a
    # git before 2.36.
    hc = _cond("hasconfig:remote.*.url:https://example.invalid/**", "rule")
    rule = {"repo/.git/rule": RULE}
    yield case(REMOTE + hc, files=rule, env=nosys)
    yield case(REMOTE + hc, files=rule, env=nosys, so="PermissionError")
    yield case(hc, files=rule, env=nosys, so="PermissionError")
    yield case(REMOTE + hc, files=rule, env=nosys, so={**SO, "hasconfig": False})
    yield case(REMOTE + hc, files=rule, env=nosys, so={**SO, "hasconfig": None})
    # Both asked: the order of the two in the config decides which raise
    # comes out, and both answer.
    both_p = prefixed + onbranch
    both_b = onbranch + prefixed
    files2 = {**pinc, **inc}
    yield case(
        both_p,
        files=files2,
        head=b"garbage\n",
        env=nosys,
        so="PermissionError",
        ab="ReadDeadline",
    )
    yield case(
        both_b,
        files=files2,
        head=b"garbage\n",
        env=nosys,
        so="PermissionError",
        ab="ReadDeadline",
    )
    yield case(both_b, files=files2, head=b"garbage\n", env=nosys)
    yield case(both_p, files=files2, head=b"garbage\n")
    # _spellings' reads: an emptied URL (resets), blank space (version),
    # a legacy remote file (legacy); each raising, and not known.
    reset = (
        b'[remote "origin"]\n\turl = https://example.invalid/a\n\turl = ""\n\turl = '
        + U
        + b"\n"
    )
    yield case(reset, env=nosys)
    yield case(reset, env=nosys, so="PermissionError")
    yield case(reset, env=nosys, so={**SO, "resets": None})
    spaced = b'[remote "origin"]\n\turl = "https://example.invalid/a\\tb"\n'
    yield case(spaced, env=nosys)
    yield case(spaced, env=nosys, so={**SO, "version": [2, 44, 0]})
    yield case(spaced, env=nosys, so={**SO, "version": [2, BIG, 0]})
    yield case(spaced, env=nosys, so="PermissionError")
    legacy = {"repo/.git/remotes/lr": b"URL: https://example.invalid/l/r\n"}
    yield case(b"", files=legacy, env=nosys)
    yield case(b"", files=legacy, env=nosys, so="PermissionError")
    # Local remotes: keyed through realpath from the base; a base holding
    # a NUL and one holding a lone surrogate raise from realpath.
    local = b'[remote "origin"]\n\turl = ../up\n'
    yield case(local, env=nosys, files={"up/x": b""})
    yield case(local, env=nosys, base="@/re\0po")
    yield case(local, env=nosys, base="@/re\ud800po")
    yield case(b'[remote "origin"]\n\turl = /abs/up\n', env=nosys, base="@/re\0po")
    # A url.<base>.insteadOf value holding a tab asks the version as a
    # remote URL holding one does.
    tabbed = (
        b'[url "https://m.invalid/"]\n\tinsteadOf = "https://example.invalid/\\tx"\n'
    )
    yield case(REMOTE + tabbed, env=nosys)
    # GIT_CONFIG_NOSYSTEM set false reads the system file: the ask is made.
    yield case(REMOTE, env={"GIT_CONFIG_NOSYSTEM": "0"}, so="PermissionError")
    # A path starting %(prefix) with no slash is a relative name: no ask.
    yield case(
        REMOTE + b"[include]\n\tpath = %(prefix)x\n", env=nosys, so="PermissionError"
    )
    # The format's own asks (gitfile_rule._git_is_at_least, made through
    # gitsystem.sources and not through _sources_once): worktreeConfig
    # below format -1 asks whether git is 2.42 or later, with or without a
    # remote, raising, answering (config.worktree read), answering with
    # the system read as well (two asks, the format's first), below 2.42
    # (config.worktree not read) and with no version named; refStorage
    # under format 1 asks whether git is 2.44 or later.
    below = b"[core]\n\trepositoryformatversion = -2\n[extensions]\n\tworktreeConfig = true\n"
    wt = {"repo/.git/config.worktree": REMOTE}
    yield case(below, env=nosys, so="PermissionError")
    yield case(below + REMOTE, env=nosys, so="PermissionError")
    yield case(below, files=wt, env=nosys)
    yield case(below, files={**wt, **sys_rule})
    yield case(below, files=wt, env=nosys, so={**SO, "version": [2, 41, 9]})
    yield case(below, files=wt, env=nosys, so={**SO, "version": None})
    reftable = b"[core]\n\trepositoryformatversion = 1\n[extensions]\n\trefStorage = reftable\n"
    yield case(reftable + REMOTE, env=nosys, so="PermissionError")
    yield case(reftable + REMOTE, env=nosys)
    yield case(reftable + REMOTE, files=sys_rule)
    yield case(reftable + REMOTE, env=nosys, so={**SO, "version": [2, 43, 0]})
    # config_unchanged: no machine files named (no ask), the files named
    # by the answer, another answer, a raise, and GIT_CONFIG_NOSYSTEM.
    cu = "cu"
    home = ["@/hm/.config/git/config", "@/hm/.gitconfig"]
    yield case(REMOTE, kind=cu, cs=[], so="PermissionError")
    yield case(REMOTE, kind=cu, cs=["@/etc/gitconfig", *home], files=sys_rule)
    yield case(REMOTE, kind=cu, cs=["@/etc/other", *home], files=sys_rule)
    yield case(REMOTE, kind=cu, cs=["@/etc/gitconfig", *home], so="PermissionError")
    yield case(REMOTE, kind=cu, cs=home, env=nosys, so="PermissionError")
    yield case(REMOTE, kind=cu, cs=["@/etc/gitconfig", *home], env=nosys)


def _kind(exc: BaseException) -> str:
    return "ValueError" if isinstance(exc, ValueError) else type(exc).__name__


def _posix_answer(row: dict[str, Any], root: Path) -> dict[str, Any]:
    root = Path(os.path.realpath(root))
    prefix = str(root)
    for rel, data in row["f"].items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data.encode("utf-8"))
    (root / "hm").mkdir(exist_ok=True)

    def at(value: str | None) -> str | None:
        if value is not None and value.startswith("@"):
            return prefix + value[1:]
        return value

    def label(text: str) -> Any:
        return text_field("t", text.replace(prefix, "<scratch>"))

    k = row["in"]
    counts = {"ns": 0, "nb": 0}
    stamps: list[bool] = []
    so = k["so"]

    def sources(stamp: bool = True) -> gitsystem.Sources:
        counts["ns"] += 1
        stamps.append(stamp)
        if isinstance(so, str):
            raise PermissionError(13, "refused")
        return gitsystem.Sources(
            own=tuple(at(p) or "" for p in so["own"]),
            system=at(so["system"]),
            prefix=at(so["prefix"]),
            hasconfig=so["hasconfig"],
            legacy=so["legacy"],
            resets=so["resets"],
            version=None if so["version"] is None else tuple(so["version"]),
        )

    asked = k["ab"]

    def run_git(*_a: Any, **_k: Any) -> Any:
        counts["nb"] += 1
        if asked == "ReadDeadline":
            raise ReadDeadline("spent")
        if asked is None:
            return subprocess.CompletedProcess([], 1, b"", b"")
        return subprocess.CompletedProcess(
            [], 0, b"refs/heads/" + asked.encode() + b"\n", b""
        )

    base_text = (
        k["base"]["t"]
        if "t" in k["base"]
        else "".join(chr(c) for c in k["base"]["t_cps"])
    )
    base = at(base_text) or ""
    env = {name: at(v) or "" for name, v in k["env"].items()}
    common = prefix + "/repo/.git"
    out: dict[str, Any] = {}
    saved = os.getcwd()
    os.chdir(root)
    try:
        with (
            mock.patch.dict(os.environ, env, clear=True),
            mock.patch.object(gitsystem, "sources", sources),
            mock.patch.object(git_runner, "run_git", run_git),
        ):
            gitconfig._clear_format_memo()
            try:
                if row["k"] == "cu":
                    config = common + "/config"
                    cap = SimpleNamespace(
                        config_sources=tuple(at(p) or "" for p in k["cs"]),
                        config_files=((config, gitconfig.file_stamp(config)),),
                    )
                    out["u"] = location_git.config_unchanged(cap)  # type: ignore[arg-type]
                else:
                    found = location_git.read_remotes(
                        common, common, lambda u: location.remote_key(u, base)
                    )
                    out["ky"] = [label(t) for t in found.keys]
                    out["al"] = [label(t) for t in found.aliases]
                    out["ot"] = [label(t) for t in found.others]
                    out["nm"] = [label(t) for t in found.sources]
                    out["dc"] = (
                        None if found.declined is None else label(found.declined)
                    )
                    out["fl"] = [label(p) for p, _s in found.files]
            except Exception as exc:  # noqa: BLE001 - the raise is the answer
                out["r"] = _kind(exc)
    finally:
        os.chdir(saved)
    out["ns"] = counts["ns"]
    out["nb"] = counts["nb"]
    if stamps:
        out["st"] = stamps[-1]
    return out


def generate_posix() -> dict[str, bytes]:
    refuse_root()
    rows = list(_posix_cases())
    lines: list[dict[str, Any]] = []
    with _sandbox.world() as world:
        top = world.root / "location-remotes-live"
        for i, row in enumerate(rows):
            root = top / str(i)
            root.mkdir(parents=True)
            answer = _posix_answer(row, root)
            shutil.rmtree(root)
            lines.append({**row, "r": answer})
    header = {"fixture": "location_remotes_live_posix", "cases": len(rows)}
    return {"location_remotes_live_posix.jsonl": jsonl([header, *lines])}
