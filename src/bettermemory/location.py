"""The caller's location (design 3.1, 8.1) and its resolution.

Each caller reads where it stands in its own namespace, from files: the
directory's repository (top level, git directory and common directory and
their filesystem objects), HEAD and the branch, up to `REF_TIPS_MAX` ref
tips (HEAD, ``refs/`` and ``packed-refs``) that decide whether any commit
is reachable, every remote URL of the config file as a remote key, the
shallow marker, the kind, the checkout token (read, and written at first
sight under the policy switch, decision D11), the init stamps, the project
files from the cwd up, the content manifest of a commit-less checkout or a
folder project, and the evicted-file state (decision D19). No git process
runs for any of it. `capture` returns that as a `Capture`; `to_location`
turns a capture into `membership_records.Location` with a history reader.

The history reader (`RepositoryHistory`) reads objects through
`gitobjects.ObjectReader` and asks ``git cat-file`` only where the reader
reports itself incomplete (design 3.1); without git on PATH it answers from
the files alone.

A capture is kept against a file signature (`signature`): the same lifetime
as `origin.capture`'s cache (`CACHE_SECONDS` on both the monotonic and the
wall clock) and the same rule, a capture is kept only when the signature
read the same before and after it. A known checkout then costs the
signature's stats and no git process (design 8.9, E16); its resolution is
the model's index lookup by object (rung 2, E29). The walk above a
repository's root is cached apart, on `project_file.above_start`. A project
file written, changed or removed at or above the cwd drops both
(`_files_moved`).

`resolve_here` resolves the caller of this process: the machine opened
once per process (`machine.open_machine`, decision D16) and recorded in the
store before any resolution, the location captured, the resolution run
under a per-location lock inside the model's ``BEGIN IMMEDIATE``
transaction, which re-checks the object key (E28), and a token re-minted
where the resolution asks for one.

The hook client (design 8.1) posts a namespace probe (`probe`). Where the
daemon reads the same object at the posted cwd, it captures there itself.
Where it does not (a container, I39 to I42), it asks the client for the
location token (`Capture.to_token`) and the client's machine, and for each
question the model asks of the repository it names the ids, and the client
answers from its own files (`answer`); the daemon never reads the client's
paths (design 8.7). A posted request with no probe (an rc3 client) is
captured at its cwd as before; where that path cannot be read the
resolution is INDETERMINATE with line L8 (I42).

The probe, the path state and host name it reads, `INDETERMINATE` and
`TOKEN_VERSION` live in `_location_probe`, which imports nothing beyond
the standard library, and are imported here unchanged: a hook posts the
probe on every turn without importing this module, and imports it only
for the witness exchange. Beyond the standard library this module imports
only `_caches`, `_location_probe`, `checkout_token`, `githead`,
`gitobjects`, `location_git`, `location_witness`, `machine` (whose
`identity_to_json` it re-exports) and `project_file`, and
`location_git` adds only `_git`, so that exchange stays light; the
membership model, the store and the config are imported where a function
needs them. The vocabulary, discovery, the `Capture` model and the
history reader live in `location_git`, and the exchange's messages
(`NeedWitnesses` and the `Answered` readers) in `location_witness`; both
import nothing from here, and their names are re-exported here.
"""

from __future__ import annotations

import contextlib
import dataclasses
import functools
import os
import re
import stat
import sys
import threading
import time
from collections.abc import Callable, Collection, Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any

from . import _caches, checkout_token, githead, gitdir_pin, gitobjects
from . import location_reftable, project_file
from ._fsutil import read_leading
from ._paths import inside
from ._paths import norm as normalize_path
from ._location_probe import (
    INDETERMINATE,
    TOKEN_VERSION,
    _hostname,
    _path_state,
    path_missing,
    probe,
    view_path,
)
from .machine import _identity_from  # the client's machine as posted
from .machine import identity_to_json as identity_to_json  # the hook client's
from .gitfile_rule import (
    _SF_DATALESS,
    _WINDOWS_RECALL,
    _common_of,
    _gitfile_target,
    _headref_content,
    _is_link,
    _recorded_reading,
    _recorded_refusal,
    earliest_naming,
    inside_reading,
    tree_format,
)

# The vocabulary, discovery, the capture model and the history reader live
# in `location_git`, which imports nothing from here. Every name a caller
# reads stays importable from here under the path it had before it moved.
# The plain imports are `__all__`'s names and the private names only this
# module reads; the `name as name` form marks a name kept for a caller
# outside this module (a public name `__all__` omits, or a private name a
# test reads), which the type checkers would otherwise see as not
# exported.
from .location_git import (
    _ABOVE,
    _ABOVE_LOCK,
    _DISCOVERY_ENV,
    _FULL_HASH,
    _HEAD_LIMIT,
    _PROJECT_FILE,
    _TOKEN_SLOT,
    BARE,
    CACHE_SECONDS,
    FETCH_BUDGET,
    FOLDER,
    LINKED,
    NO_CWD,
    NO_MACHINE,
    OUTSIDE,
    PRIMARY,
    PROBE_BUDGET,
    REF_TIPS_MAX,
    NOT_READ,
    REPO,
    UNANSWERED,
    WALK_LIMIT,
    Capture,
    DiscoveryDies,
    GitDies,
    Key,
    RepositoryHistory,
    _clear_above,
    _discover,
    _Git,
    _inside,
    _key,
    _manifest,
    _ref_tips,
    _resolve_head,
    bounded_read,
    bounded_reads,
    _at_dotgit,
    config_unchanged,
    read_remotes,
)
from .location_git import (
    _GIT_TIMEOUT_SECONDS as _GIT_TIMEOUT_SECONDS,
    BLOB_LOOK as BLOB_LOOK,
    BLOB_MIN_SIZE as BLOB_MIN_SIZE,
    BLOBS_PER_WITNESS as BLOBS_PER_WITNESS,
    CACHE_CAP as CACHE_CAP,
    EXCHANGE_ROUNDS as EXCHANGE_ROUNDS,
    MANIFEST_LIMIT as MANIFEST_LIMIT,
    FileSeen as FileSeen,
    _init_stamps as _init_stamps,
    walk as walk,
)

# What a capture reads of whether its git directory's file system keeps
# FILETIME's ticks (ENG-235) lives in `location_stamps`.
from .location_stamps import capture_ticks, stat_each
from .origin_remote import one_spelling

# The witness exchange's messages live in `location_witness`, which
# imports nothing from here. The names both modules read are not patch
# points: `NeedWitnesses` (defined there, raised by its readers, caught
# in `resolve_hook` here), `_FULL_HASH` (from `location_git`) and the
# `checkout_token` module are bound in each, so a patch on one module's
# binding misses the other's readers.
from .location_witness import (
    AnsweredHistory as AnsweredHistory,  # tests/test_location_reachable.py
    AnsweredLiveness as AnsweredLiveness,  # tests/test_membership_resolution.py
    AnsweredToken as AnsweredToken,  # resolve_hook's witness path, below
    ExchangeReads as ExchangeReads,  # resolve_hook's declared folders, below
    NeedWitnesses as NeedWitnesses,  # tests/test_membership_resolution.py
    asked_views as asked_views,  # answer's view questions, below
    independent_answer as independent_answer,  # answer's ENG-216 question, below
    remint_answer as remint_answer,  # answer's re-mint question, below
)

if TYPE_CHECKING:
    from .config import Config
    from .machine import MachineIdentity
    from .membership import Checkout, Location, Membership, Resolution, View
    from .store import RecordHome, Store

__all__ = [
    "BARE",
    "CACHE_SECONDS",
    "FETCH_BUDGET",
    "FOLDER",
    "INDETERMINATE",
    "LINKED",
    "NO_CWD",
    "NO_MACHINE",
    "OUTSIDE",
    "PRIMARY",
    "PROBE_BUDGET",
    "REF_TIPS_MAX",
    "REPO",
    "TOKEN_VERSION",
    "UNANSWERED",
    "WALK_LIMIT",
    "AnsweredHistory",
    "AnsweredLiveness",
    "AnsweredToken",
    "Caller",
    "Capture",
    "Exchange",
    "Key",
    "NeedWitnesses",
    "RepositoryHistory",
    "answer",
    "bounded_read",
    "capture",
    "capture_location",
    "capture_token",
    "continuity",
    "forget_session",
    "object_key",
    "path_liveness",
    "path_liveness_many",
    "probe",
    "process_machine",
    "remote_key",
    "resolve_caller",
    "resolve_hook",
    "resolve_here",
    "signature",
    "to_location",
    "view_path",
    "view_state",
]


# ---------------------------------------------------------------------------
# Filesystem objects
# ---------------------------------------------------------------------------

#: Whether birth times are read; tests switch it off to act as a platform
#: or filesystem that reports none.
REPORT_BIRTH = True

_STATX_LOCK = threading.Lock()
_STATX: list[Any] = []


def _statx_birth(path: str) -> int | None:
    """Birth time in ns through statx(2) with STATX_BTIME, called through
    ctypes from the C library (glibc and musl alike) where the filesystem
    reports it (design 8.7); None where the mask says it does not or the
    call is missing. Linux only."""
    if not sys.platform.startswith("linux"):
        return None
    import ctypes

    with _STATX_LOCK:
        if not _STATX:
            try:
                libc = ctypes.CDLL(None, use_errno=True)
                fn = libc.statx
                fn.argtypes = [
                    ctypes.c_int,
                    ctypes.c_char_p,
                    ctypes.c_int,
                    ctypes.c_uint,
                    ctypes.c_void_p,
                ]
                fn.restype = ctypes.c_int
                _STATX.append(fn)
            except (OSError, AttributeError):
                _STATX.append(None)
        fn = _STATX[0]
    if fn is None:
        return None
    buf = ctypes.create_string_buffer(256)
    at_fdcwd, statx_btime = -100, 0x800
    if fn(at_fdcwd, os.fsencode(path), 0, statx_btime, buf) != 0:
        return None
    raw = buf.raw
    if not int.from_bytes(raw[0:4], "little") & statx_btime:  # stx_mask
        return None
    seconds = int.from_bytes(raw[80:88], "little", signed=True)  # stx_btime
    nanos = int.from_bytes(raw[88:92], "little")
    return seconds * 1_000_000_000 + nanos


def _birth(path: str, st: os.stat_result) -> int | None:
    """The birth time of `path` in ns: ``st_birthtime`` on macOS and BSD,
    the creation time on Windows, statx on Linux (design 8.7)."""
    if not REPORT_BIRTH:
        return None
    exact = getattr(st, "st_birthtime_ns", None)
    if isinstance(exact, int):
        return exact
    seconds = getattr(st, "st_birthtime", None)
    if isinstance(seconds, (int, float)):
        return int(seconds * 1_000_000_000)
    if sys.platform == "win32":
        # Before 3.12 Windows reports the creation time as st_ctime.
        return st.st_ctime_ns
    return _statx_birth(path)


def object_key(path: str, st: os.stat_result | None = None) -> Key | None:
    """`path`'s filesystem object, or None when it cannot be stat'ed."""
    if st is None:
        try:
            st = os.stat(path)
        except (OSError, ValueError):
            return None
    birth = _birth(path, st)
    return (str(st.st_dev), str(st.st_ino), None if birth is None else str(birth))


def _evicted(st: os.stat_result) -> bool:
    """Whether a file provider holds the file's data elsewhere (design 3.1,
    D19): SF_DATALESS on macOS, the recall attributes on Windows."""
    if getattr(st, "st_flags", 0) & _SF_DATALESS:
        return True
    return bool(getattr(st, "st_file_attributes", 0) & _WINDOWS_RECALL)


def _read_one(path: str) -> None:
    read_leading(path, 0)


def _fetch(path: str, budget: float) -> bool:
    """Ask the provider for an evicted file: a read on a worker thread,
    which makes the provider download it, waited on for `budget` seconds.
    A fetch that outruns the budget keeps running; the caller defers
    (design 3.1, D19). One fetch of a path is in flight at a time
    (`bounded_read`, ENG-160): a capture that finds one waits on it within
    its own budget, and one past the budget defers at once, where each
    capture started another read on another thread."""

    def read() -> None:
        with contextlib.suppress(OSError):
            _read_one(path)

    if bounded_read(path, "fetch", read, budget) is UNANSWERED:
        return False
    try:
        return not _evicted(os.stat(path))
    except OSError:
        return False


def _stamp(path: str) -> tuple[int, int, int, int, int] | None:
    try:
        return githead.stamp(path)
    except (OSError, ValueError):
        return (-1, -1, -1, -1, -1)


# ---------------------------------------------------------------------------
# Remote keys
# ---------------------------------------------------------------------------

_SCHEME_URL = re.compile(
    r"^[a-z][a-z0-9+.-]*://(?:[^@/]+@)?([^/:]+)(?::\d+)?/(.+)$", re.IGNORECASE
)
_SCP_URL = re.compile(r"^(?:[^@/]+@)?([^:/]+):(.+)$")
_DRIVE = re.compile(r"[A-Za-z]:")

#: The path functions a local remote is keyed with: the platform's own. A
#: module constant, so a test can key a Windows remote on any host by
#: swapping it and `_url_path` (``tests/test_location_remote_key.py``).
_PATH = os.path


def remote_key(url: str | None, base: str | None = None) -> str | None:
    """``host/owner/name``, lower case, without a ``.git`` suffix: the
    spelling two URLs of one hosted repository share, by whichever address
    of the service's they go (`one_spelling`). A ``file://`` URL or a path is ``local:<absolute path>``, a relative path taken from `base`
    (the repository's top level), as the prototype keys them. A file URL
    names the path `_file_url_path` reads from it, so it keys the same as
    that path written plainly: ``file:///D:/a/repo`` and ``D:\\a\\repo`` on
    Windows, ``file:///home/a/repo`` and ``/home/a/repo`` elsewhere."""
    if not url:
        return None
    text = url.strip()
    if not text:
        return None
    if text.lower().startswith("file://"):
        return "local:" + _local(_file_url_path(text), base)
    # Four letters past ASCII fold onto i, k and s (`re.IGNORECASE`); git
    # reads a scheme of ASCII letters only.
    m = _SCHEME_URL.match(text) if text.partition("://")[0].isascii() else None
    if m:
        host, rest = m.group(1), m.group(2)
    else:
        scp = _SCP_URL.match(text)
        drive = len(text) > 1 and text[1] == ":" and text[0].isalpha()
        if scp is None or text.startswith(("/", ".", "\\")) or drive:
            return "local:" + _local(text, base)
        host, rest = scp.group(1), scp.group(2)
    rest = rest.strip("/")
    if rest.endswith(".git"):
        rest = rest[:-4]
    web = m is not None and text.partition(":")[0].lower() in ("http", "https")
    host, rest = one_spelling(host.lower(), rest.lower(), web=web)
    return f"{host}/{rest}"


def _local(path: str, base: str | None) -> str:
    joined = path if _PATH.isabs(path) or base is None else _PATH.join(base, path)
    resolved = _PATH.realpath(joined)
    return normalize_path(resolved)


def _url_path(path: str) -> str:
    """`urllib.request.url2pathname`, imported at the call: only a file URL
    needs it. A test of Windows keys swaps in that platform's."""
    from urllib.request import url2pathname

    return url2pathname(path)


def _file_url_path(url: str) -> str:
    """The path a ``file://`` URL names here, read the way git reads one
    (``parse_connect_url`` in git's ``connect.c``): percent-decoded, and the
    path everything after the authority, a ``?`` or ``#`` in it included.

    Off Windows git drops the authority, so ``file:///x``,
    ``file://localhost/x`` and ``file://host/x`` are all ``/x``, and the
    path is only decoded: `url2pathname` there is this `unquote`, except
    that Python 3.14's splits off a ``?`` or ``#`` part git keeps. On
    Windows a drive in the URL path (``file:///D:/x``) or as its authority
    (git's ``file://D:/x``) is that drive and ``localhost`` is this
    machine, read through `_url_path` (`urllib.request.url2pathname`);
    any other host names a UNC share, ``file://host/share/x`` being
    ``\\\\host\\share\\x``, spelled here because 3.14's `url2pathname` reads
    this machine's own name as no host at all. Stripping the scheme alone
    leaves ``/D:/x``, which no Windows path function reads as the drive,
    and a clone of a file URL would lose its lineage there."""
    from urllib.parse import unquote

    host, slash, rest = url[len("file://") :].partition("/")
    path = slash + rest
    if _PATH.sep != "\\":
        return unquote(path)
    if _DRIVE.fullmatch(host):
        path, host = "/" + host + path, ""
    if host and host.lower() != "localhost":
        return "\\\\" + host + unquote(path).replace("/", "\\")
    # Quoted, a query or fragment reaches `url2pathname` as part of the
    # path and comes back decoded, as git reads it.
    shaped = path.replace("?", "%3F").replace("#", "%23")
    try:
        return _url_path(shaped)
    except (OSError, ValueError):
        return unquote(path).replace("/", "\\")


# ---------------------------------------------------------------------------
# The capture
# ---------------------------------------------------------------------------


def _walk_files(
    cwd: str, root: str | None
) -> tuple[project_file.Walk, tuple[FileSeen, ...], tuple[str, ...]]:
    """The project files from `cwd` up (`project_file.find`): inside a
    repository the part from the cwd to the root is read on every capture
    and the part above the root comes from its own cache, keyed on
    `project_file.above_start` with the capture's lifetime (design 3.1).
    Without a repository the whole walk is read."""
    above: project_file.Above | None = None
    start = project_file.above_start(cwd, root) if root is not None else None
    drops = _DROPS
    now, wall = time.monotonic(), time.time()
    if start is not None:
        with _ABOVE_LOCK:
            hit = _ABOVE.get(str(start))
        if hit is not None and _fresh(hit[0], hit[1], now, wall):
            above = hit[2]
    walk = project_file.find(cwd, root, above=above)
    if start is not None and above is None:
        with _ABOVE_LOCK:
            if drops == _DROPS:
                _ABOVE[str(start)] = (now, wall, walk.above)
            while len(_ABOVE) > CACHE_CAP:
                del _ABOVE[next(iter(_ABOVE))]
    files = tuple(
        FileSeen(
            id=f.id,
            name=f.name,
            dir=str(f.directory),
            path=str(f.path),
            key=object_key(str(f.directory)),
        )
        for f in walk.files
    )
    return walk, files, tuple(e.line for e in walk.errors)


def _file_tracked(common_dir: str, head: str) -> bool | None:
    """Whether HEAD's tree has the project file at its root, read through
    the object reader; None when the objects do not say."""
    reader = gitobjects.ObjectReader(common_dir)
    commit = reader.commit(head)
    if commit is None:
        return None
    entries = reader.tree(commit.tree)
    if entries is None:
        return None
    wanted = _PROJECT_FILE.encode()
    return any(e.name == wanted and not stat.S_ISDIR(e.mode) for e in entries)


def _token_fields(
    git: _Git, *, write_token: bool
) -> tuple[str | None, str | None, str]:
    """(token found, token written, status) for the git directory: read,
    and written where absent and the policy allows (decision D11). An
    existing token, or a file that is not one, is never replaced."""
    found = checkout_token.read(git.git_dir)
    if found.state == "present":
        return found.token, None, "present"
    if found.state != "absent":
        return None, None, f"failed:{found.state}"
    if not write_token:
        return None, None, "skipped:policy"
    wrote = checkout_token.write(git.git_dir, policy=True, bare=git.kind == BARE)
    if wrote.status == "written":
        return None, wrote.token, "written"
    if wrote.status == "exists":
        return wrote.token, None, "present"
    if wrote.status == "malformed":
        return None, None, "failed:malformed"
    return None, None, wrote.status


def _indeterminate(cwd: str, detail: str, key: Key | None = None) -> Capture:
    return Capture(
        cwd=cwd, state=INDETERMINATE, detail=detail, cwd_key=key, hostname=_hostname()
    )


def _capture_uncached(
    cwd: str, *, write_token: bool, budget: float, manifest: bool
) -> Capture:
    state, st, why = _path_state(cwd)
    if state != "present" or st is None:
        # Nothing can be read here: the location is keyed as a view
        # records the path, so a write it homes (B6) settles when the
        # checkout there is resolved (ENG-155).
        detail = f"cwd {state}: {why}" if why else f"cwd {state}"
        return _indeterminate(view_path(cwd), detail)
    try:
        real = os.path.realpath(cwd)
    except (OSError, ValueError) as exc:
        return _indeterminate(view_path(cwd), f"cwd unreadable: {exc}")
    cwd_key = object_key(real, st)
    host = _hostname()
    try:
        git = _discover(real)
    except OSError as exc:
        return _indeterminate(real, f"unreadable: {exc}", cwd_key)
    except DiscoveryDies as exc:
        # git dies before it walks (ENG-232): no repository anywhere.
        return _indeterminate(real, f"discovery: {exc}", cwd_key)
    except GitDies as exc:
        # git dies on the format of the repository its walk reaches, and
        # reads nothing there, or that format is not known here: never a
        # folder outside one (ENG-207).
        return _indeterminate(real, f"repository format: {exc}", cwd_key)
    if git is None:
        walk, files, errors = _walk_files(real, None)
        folder = walk.folder
        if folder is None:
            lost = _lost_git_dir(real)
            if lost is not None:
                # git dies here too, and there is a repository: a linked
                # worktree whose repository was moved, until `git worktree
                # repair`. Read as a folder outside one, what was saved in
                # it was global.
                return _indeterminate(
                    real,
                    f"its .git names a git directory that {lost}; for a "
                    "worktree whose repository moved, git worktree repair, run in "
                    "that repository, mends it",
                    cwd_key,
                )
            return Capture(
                cwd=real,
                state=OUTSIDE,
                files=files,
                file_errors=errors,
                cwd_key=cwd_key,
                hostname=host,
            )
        root = str(folder.directory)
        return Capture(
            cwd=real,
            state=OUTSIDE,
            kind=FOLDER,
            root=root,
            object_key=object_key(root),
            files=files,
            file_errors=errors,
            manifest=_manifest(root) if manifest else None,
            cwd_key=cwd_key,
            hostname=host,
        )
    kept = kept_apart(git)
    git = _real_git(git)
    common_st, own_st, root_st = stat_each((git.common_dir, git.git_dir, git.root))
    common_key = object_key(git.common_dir, common_st) if common_st else None
    own_key = object_key(git.git_dir, own_st) if own_st else None
    root_key = object_key(git.root, root_st) if git.root and root_st else None
    read = [st, common_st, own_st, root_st]
    for name in ("HEAD", "config"):
        path = os.path.join(git.git_dir if name == "HEAD" else git.common_dir, name)
        try:
            fst = os.stat(path)
        except OSError:
            continue
        read.append(fst)
        if _evicted(fst) and not _fetch(path, budget):
            # Not on this disk and not fetched within the budget: what stat
            # gives is kept and nothing is read (design 3.1, D19).
            token: str | None = None
            status = "not_read:evicted"
            tpath = str(checkout_token.token_path(git.git_dir))
            try:
                if not _evicted(os.stat(tpath)):
                    token = checkout_token.read(git.git_dir).token
                    status = "present" if token else status
            except OSError:
                pass
            return Capture(
                cwd=real,
                state=REPO,
                root=git.root or git.git_dir,
                kind=git.kind,
                git_dir=git.git_dir,
                common_dir=git.common_dir,
                object_key=own_key,
                common_object_key=common_key,
    if head is None and branch is None and location_reftable.is_stub(git.git_dir):
        asked = location_reftable.asked_head(git.git_dir)
        listed = location_reftable.asked_tips(git.git_dir)
        if asked is None or listed is None:
            return _indeterminate(real, "git did not answer for its refs", cwd_key)
        (head, branch), tips = asked, listed
                root_object_key=root_key,
                cwd_key=cwd_key,
                token=token,
                token_status=status,
                evicted=True,
                detail=path,
                hostname=host,
            )
    head, branch = _resolve_head(git)
    tips = _ref_tips(git)
    base = git.root or git.git_dir
    # Each remote as written and as its insteadOf rewrites it (ENG-160),
    # its alias keys and the config files read for it (ENG-207). Where the
    # files do not settle what git reads of them (an include under a
    # condition not evaluated as git does, a configuration git refuses, a
    # legacy remote file not read), the capture declines rather than key
    # another answer, and is not kept.
    remotes = read_remotes(git.common_dir, git.git_dir, lambda u: remote_key(u, base))
    if remotes.declined is not None:
        return _indeterminate(real, f"remotes not settled: {remotes.declined}", cwd_key)
    token, written, status = _token_fields(git, write_token=write_token)
    # A git directory kept apart (`kept`, read above) keeps no pointer back
    # to its tree, so `capture` records the folder followed in the state
    # directory (ENG-206), whatever the token's policy: nothing is written
    # into the repository.
    walk, files, errors = _walk_files(real, git.root or git.git_dir)
    tracked: bool | None = None
    if walk.root is not None and head is not None:
        tracked = _file_tracked(git.common_dir, head)
    keep_manifest = manifest and head is None and not tips and git.root is not None
    stamps = _init_stamps(git.git_dir, linked=git.kind == LINKED)
    return Capture(
        cwd=real,
        state=REPO,
        root=git.root or git.git_dir,
        kind=git.kind,
        git_dir=git.git_dir,
        common_dir=git.common_dir,
        object_key=own_key,
        common_object_key=common_key,
        root_object_key=root_key,
        cwd_key=cwd_key,
        head=head,
        branch=branch,
        ref_tips=tips,
        remote_keys=remotes.keys,
        alias_keys=remotes.aliases,
        other_keys=remotes.others,
        config_files=remotes.files,
        config_sources=remotes.sources,
        shallow=os.path.isfile(os.path.join(git.common_dir, "shallow")),
        token=token,
        token_written=written,
        token_status=status,
        stamps=stamps,
        ticks=capture_ticks(own_st, own_key, read, stamps),
        files=files,
        file_errors=errors,
        file_tracked=tracked,
        manifest=_manifest(git.root) if keep_manifest and git.root else None,
        hostname=host,
        main_tree=has_main_tree(git),
        kept_apart=kept,
    )


def _lost_git_dir(cwd: str) -> str | None:
    """What became of the git directory a ``.git`` file names that git meets
    first from `cwd` up, where the OS says that nothing is there
    (`path_gone`) or cannot say (a dropped mount). A file that names another
    folder's git directory, or one that names none, is none: discovery passed
    over it (`gitfile_refusal`)."""
    for d in githead.probed(cwd, None):
        dotgit = os.path.join(d, ".git")
        if os.path.isfile(dotgit):
            named = _gitfile_target(dotgit)
            state = "present" if named is None else _path_state(named)[0]
            if state == "present":
                return None
            how = "is gone" if state == "gone" else "cannot be read"
            return f"{how}, {named}"
    return None


def has_main_tree(found: _Git) -> bool:
    """Whether the linked worktree `found` belongs to a repository whose main
    working tree is the folder holding its common directory: that is a
    ``.git``, and its own config puts its working tree there
    (`gitfile_rule.inside_reading`, as a walk started inside it reads it).
    A bare repository cloned as ``.git`` with its worktrees beside it has no
    main working tree, and a ``core.worktree`` puts it elsewhere; the folder
    is then one like any other, and a project file in it a workspace's
    (ENG-441)."""
    if found.kind != LINKED or os.path.basename(found.common_dir) != ".git":
        return False
    return inside_reading(found.common_dir)[1] is not None


def kept_apart(found: _Git) -> bool:
    """Whether `found` (as discovery gives it, before its paths are
    resolved) was reached through a ``.git`` entry naming a git directory
    kept apart (``--separate-git-dir``): a primary checkout found from a
    ``.git`` entry that is not a directory of its own (a file, or a link)
    whose config names no ``core.worktree`` git reads (`tree_format`), so
    git keeps no pointer back to its tree."""
    if found.kind != PRIMARY or found.dotgit in (None, found.git_dir):
        # Found at its own `.git` directory, or not from a `.git` entry.
        return False
    if found.root is None:
        return False
    try:
        own = os.lstat(os.path.join(found.root, ".git"))
    except (OSError, ValueError):
        return False
    if stat.S_ISDIR(own.st_mode) and not _is_link(own):
        return False
    return tree_format(found.git_dir).worktree is None


def record_working_tree(git_dir: str, tree: str) -> str:
    """Record the folder `tree` as the working tree of the git directory
    kept apart `git_dir` (`kept_apart`), where nothing is recorded for it
    or the record names a folder whose ``.git`` is gone or names another
    git directory now (ENG-206). A record naming another folder whose
    ``.git`` still names it, or cannot be read (one made between the
    follow and this call), is left as it is. Returns ``first`` where this
    call made the git directory's first record, which the resolution
    checks against the store's earlier views (`location._earlier_tree`);
    ``elsewhere`` where another folder holds the record, so the follow
    stands refused; ``kept`` otherwise (recorded here already, a record
    replaced, or a write the state directory refused). Writes the state
    directory only."""
    pin = gitdir_pin.recorded(git_dir)
    # The recorded folder is read bounded (`_recorded_reading`, ENG-156).
    why, here = _recorded_reading(pin, git_dir, tree)
    if here or why is not None:
        return "kept" if here else "elsewhere"
    if gitdir_pin.put(git_dir, tree, pin):
        return "first" if pin is None else "kept"
    # A first record another capture made meanwhile stands: read it again.
    if _recorded_refusal(gitdir_pin.recorded(git_dir), git_dir, tree) is not None:
        return "elsewhere"
    return "kept"


def _real_git(git: _Git) -> _Git:
    """The repository's paths resolved through links, as the view and the
    checkout record them."""
    return _Git(
        dotgit=None if git.dotgit is None else os.path.realpath(git.dotgit),
        git_dir=os.path.realpath(git.git_dir),
        common_dir=os.path.realpath(git.common_dir),
        root=None if git.root is None else os.path.realpath(git.root),
        kind=git.kind,
    )


# ---------------------------------------------------------------------------
# The signature and the cache
# ---------------------------------------------------------------------------


def signature(cwd: str, *, read_head: bool = False) -> tuple[Any, ...] | None:
    """The change detector a capture of `cwd` is kept against, or None when
    no capture there is kept (GIT_DIR and its kin set, an evicted HEAD or
    config, a cwd that cannot be stat'ed). In a repository: the cwd's
    object, the ``.git`` entry and the git directory, HEAD's bytes and
    stamp, the loose ref HEAD names, packed-refs, config, the shallow
    marker, the token, the project files from the cwd to the root, and
    while HEAD is unborn the ref tips themselves. Outside one: the cwd's
    object and its own project file; the discovery walk that found no
    repository runs on every call, so ``git init`` at the cwd or above is
    seen. The walk takes a ``HEAD`` by its presence (`read_head` False,
    `_discover`): the bytes read here are tested by git's rule instead, and
    one git does not read as a ``HEAD`` sends the call to a walk that reads
    each, as the capture's does, so HEAD is read once a prompt."""
    if any(os.environ.get(v) for v in _DISCOVERY_ENV):
        return None
    try:
        st = os.stat(cwd)
    except (OSError, ValueError):
        return None
    cwd_part = (cwd, st.st_dev, st.st_ino)
    try:
        git = _discover(cwd, read_head=read_head)
    except (OSError, GitDies):
        return None
    if git is None:
        return (OUTSIDE, cwd_part, _stamp(os.path.join(cwd, _PROJECT_FILE)))
    try:
        head_path = os.path.join(git.git_dir, "HEAD")
        hst = os.stat(head_path)
        if _evicted(hst):
            return None
        try:
            cst: os.stat_result | None = os.stat(os.path.join(git.common_dir, "config"))
        except FileNotFoundError as exc:
            if not path_missing(exc):
                return None  # a share that does not answer (ENG-217)
            cst = None
        if cst is not None and _evicted(cst):
            return None
        head_bytes = read_leading(head_path, _HEAD_LIMIT)[:_HEAD_LIMIT]
    except OSError:
        return None
    if not read_head and not _headref_content(head_bytes):
        return signature(cwd, read_head=True)
    ref_part: Any = None
    refs_part: Any = None
    text = head_bytes.decode("utf-8", errors="replace").strip()
    if text.startswith("ref:"):
        name = text[4:].strip()
        per_worktree = name.startswith(
            ("refs/bisect/", "refs/rewritten/", "refs/worktree/")
        )
        base = git.git_dir if per_worktree else git.common_dir
        ref_part = _stamp(os.path.join(base, *name.split("/")))
        if name == location_reftable.STUB:
            lists = location_reftable.table_lists(git.git_dir, git.common_dir)
            ref_part = tuple(map(_stamp, lists))
        elif ref_part is None:
            # No loose file for the branch: packed, or unborn. A first
            # branch or remote-tracking ref elsewhere makes an unborn
            # repository born (design 2.1), and adds an entry here.
            refs_part = (
                _stamp(os.path.join(git.common_dir, "refs", "heads")),
                _stamp(os.path.join(git.common_dir, "refs", "remotes")),
            )
    inner: list[Any] = []
    root = git.root if git.root is not None else git.git_dir
    d = cwd if _inside(cwd, root) else root
    while True:
        inner.append(_stamp(os.path.join(d, _PROJECT_FILE)))
        if os.path.normpath(d) == os.path.normpath(root):
            break
        parent = os.path.dirname(d)
        if parent == d:
            break
        d = parent
    return (
        REPO,
        cwd_part,
        git.dotgit,
        None if git.dotgit is None else _stamp(git.dotgit),
        git.git_dir,
        git.common_dir,
        head_bytes,
        (hst.st_mtime_ns, hst.st_ctime_ns, hst.st_size, hst.st_ino),
        ref_part,
        _stamp(os.path.join(git.common_dir, "packed-refs")),
        None
        if cst is None
        else (cst.st_mtime_ns, cst.st_ctime_ns, cst.st_size, cst.st_ino),
        _stamp(os.path.join(git.common_dir, "shallow")),
        (_TOKEN_SLOT, _stamp(str(checkout_token.token_path(git.git_dir)))),
        tuple(inner),
        refs_part,
    )


def _masked(sig: tuple[Any, ...] | None) -> tuple[Any, ...] | None:
    """The signature with the token's slot blanked: a capture that wrote
    the token compares its before and after on everything else."""
    if sig is None:
        return None
    return tuple(
        (_TOKEN_SLOT, None)
        if isinstance(part, tuple) and part and part[0] == _TOKEN_SLOT
        else part
        for part in sig
    )


@dataclass(frozen=True)
class _Entry:
    capture: Capture
    signature: tuple[Any, ...]
    monotonic: float
    wall: float


_CACHE_LOCK = threading.Lock()
_CACHE: dict[tuple[str, bool, bool], _Entry] = {}
#: How often everything kept was dropped (`forget`): a capture or a walk that
#: began before a drop is not kept after it.
_DROPS = 0


#: The project file's stamp in each folder at or above a captured cwd, as
#: the last capture below it read it (`_files_moved`).
_FILES_SEEN: dict[str, tuple[int, int, int, int, int] | None] = {}
#: Folders whose stamps are kept; past it everything kept is dropped with
#: them, since a capture may only stand on a stamp that is still held.
_FILES_SEEN_CAP = 4096


@_caches.register
def _clear_cache() -> None:
    with _CACHE_LOCK:
        _CACHE.clear()
        _FILES_SEEN.clear()


def _files_moved(cwd: str) -> bool:
    """Whether a project file at or above `cwd` was written, changed or
    removed since a capture last looked there. A capture's signature
    stamps the repository's own files, and the walk above a root is kept by
    time alone, so ``project init`` in a folder above would else go unseen
    by a running daemon for `CACHE_SECONDS`: what is saved below it
    meanwhile would be filed outside the project for good. One stat for each folder up to the file system's root; the
    folder is resolved here only while no capture of `cwd` is kept, which
    holds it resolved."""
    with _CACHE_LOCK:
        kept = [_CACHE.get((cwd, w, m)) for w in (True, False) for m in (True, False)]
    folder = next((e.capture.cwd for e in kept if e is not None), None)
    try:
        folder = folder or os.path.realpath(cwd)
    except (OSError, ValueError):
        return False  # nothing is read there, and nothing kept
    now: dict[str, tuple[int, int, int, int, int] | None] = {}
    while folder not in now:
        now[folder] = _stamp(os.path.join(folder, _PROJECT_FILE))
        folder = os.path.dirname(folder)
    with _CACHE_LOCK:
        moved = any(_FILES_SEEN.get(d, s) != s for d, s in now.items())
        if len(_FILES_SEEN) + len(now) > _FILES_SEEN_CAP:
            _FILES_SEEN.clear()
            moved = True
        _FILES_SEEN.update(now)
    return moved


def forget(cwd: str | None = None) -> None:
    """Drop the kept captures (of `cwd` only, when given): after a token
    is re-minted, or `bettermemory project init` wrote a project file."""
    global _DROPS
    with _CACHE_LOCK:
        if cwd is None:
            _CACHE.clear()
            _DROPS += 1
        else:
            for key in [k for k in _CACHE if k[0] == cwd]:
                del _CACHE[key]
    if cwd is None:
        _clear_above()


def _fresh(monotonic: float, wall: float, now: float, now_wall: float) -> bool:
    return (
        0.0 <= now - monotonic < CACHE_SECONDS
        and 0.0 <= now_wall - wall < CACHE_SECONDS
    )


def capture(
    cwd: str,
    *,
    write_token: bool,
    budget: float = FETCH_BUDGET,
    manifest: bool = True,
    use_cache: bool = True,
    record_tree: bool = True,
) -> Capture:
    """The capture of `cwd` (design 3.1), from the cache while its
    signature reads as it did, the config files read for its remotes
    stamp as they did and are those git reads (`config_unchanged`,
    ENG-207) and it is younger than `CACHE_SECONDS` on both clocks.
    `write_token` is the policy switch (``membership.write_token``);
    `budget` the seconds a fetch of an evicted HEAD or config may take;
    `manifest` whether the content manifest is read (the hook client's
    first post leaves it out). A capture is kept only when the signature
    read the same before and after it (the token's own slot aside when
    this capture wrote the token), never an indeterminate or evicted one.
    Where it follows a git directory kept apart (``Capture.kept_apart``),
    its folder is recorded as that git directory's working tree unless
    `record_tree` is off (the migration's read-only probe) or another
    folder is recorded (`record_working_tree`, ENG-206), cached or not.
    Every kept capture is dropped where a project file above `cwd` came,
    changed or went since the last one (`_files_moved`)."""
    if _files_moved(cwd):
        forget()
    got = _capture_cached(
        cwd,
        write_token=write_token,
        budget=budget,
        manifest=manifest,
        use_cache=use_cache,
    )
    if not (record_tree and got.kept_apart and got.git_dir and got.root):
        return got
    recorded = record_working_tree(got.git_dir, got.root)
    if recorded == "first":
        return dataclasses.replace(got, tree_recorded=True)
    if recorded == "elsewhere":
        # Another folder's record landed between the follow and this
        # check: read the cwd again under it, which refuses the follow.
        forget(cwd)
        return _capture_cached(
            cwd,
            write_token=write_token,
            budget=budget,
            manifest=manifest,
            use_cache=False,
        )
    return got


def _capture_cached(
    cwd: str,
    *,
    write_token: bool,
    budget: float,
    manifest: bool,
    use_cache: bool,
) -> Capture:
    """`capture` without the working tree's record."""
    key = (cwd, write_token, manifest)
    drops = _DROPS
    before = signature(cwd) if use_cache else None
    now, wall = time.monotonic(), time.time()
    if before is not None:
        with _CACHE_LOCK:
            entry = _CACHE.get(key)
        if (
            entry is not None
            and entry.signature == before
            and _fresh(entry.monotonic, entry.wall, now, wall)
            and config_unchanged(entry.capture)
        ):
            return entry.capture
    got = _capture_uncached(
        cwd, write_token=write_token, budget=budget, manifest=manifest
    )
    if before is None or got.state == INDETERMINATE or got.evicted:
        return got
    after = signature(cwd)
    if after is None:
        return got
    same = (
        after == before
        if got.token_written is None
        else _masked(after) == _masked(before)
    )
    if not same:
        return got
    kept = got
    if got.token_written is not None:
        # The next capture reads the token this one wrote.
        kept = dataclasses.replace(
            got, token=got.token_written, token_written=None, token_status="present"
        )
    with _CACHE_LOCK:
        if drops != _DROPS:
            return got
        _CACHE.pop(key, None)
        _CACHE[key] = _Entry(kept, after, now, wall)
        while len(_CACHE) > CACHE_CAP:
            del _CACHE[next(iter(_CACHE))]
    return got


def capture_token(
    cwd: str, *, write_token: bool, budget: float = FETCH_BUDGET, manifest: bool = True
) -> dict[str, Any]:
    """The location token of `cwd` (`Capture.to_token`): what the hook
    client posts where the daemon cannot read its path."""
    return capture(
        cwd, write_token=write_token, budget=budget, manifest=manifest
    ).to_token()


# ---------------------------------------------------------------------------
# The witness exchange (design 8.7)
# ---------------------------------------------------------------------------


def _git_dir_at(path: str, kind: str) -> str | None:
    if kind == BARE:
        return path
    dotgit = os.path.join(path, ".git")
    try:
        st = os.lstat(dotgit)
    except (OSError, ValueError):
        return None
    if stat.S_ISDIR(st.st_mode) and not _is_link(st):
        return dotgit
    # A pointer discovery would not follow, a `.git` file's or a link's,
    # names no git directory here either (ENG-158, ENG-206), nor one git
    # dies on.
    try:
        found = _at_dotgit(path, dotgit, st)
    except GitDies:
        return None
    return None if found is None else found.git_dir


def continuity(
    token: str | None,
    last_head: str | None,
    stamps: Iterable[Sequence[Any]],
    *,
    token_here: str | None,
    head_here: str | None,
    stamps_here: Iterable[Sequence[Any]],
    holds: Callable[[Sequence[str]], Collection[str]],
    confirms: Callable[[], bool] | None = None,
    superseded: bool = False,
    reminted: Callable[[], bool] | None = None,
) -> tuple[bool, str]:
    """Witness O where birth time cannot decide (design 2.2, decision
    B18): an object with the recorded device and inode number continues
    the recorded checkout when the token there is the checkout's; without
    a recorded token, when the checkout's last HEAD is HEAD there or is
    held there (`holds`, asked only then); commit-less and token-less,
    when an init stamp is equal (amendment A2: equality, no clock); where
    none of those can be read (a folder project has none), when another
    witness confirms the same object (`confirms`: F for a folder project,
    S or H for a repository; decision B20). Returns whether it continues
    and the witness that decided (``remint``, ``token``, ``last_head``,
    ``init_stamps``, ``same_object`` or ``nothing_observable``). Rung 2
    of the model (`membership.Membership._by_object`) and the liveness of
    a view (`view_state`) both apply this one rule. A token there that
    names the recorded one as the token it replaced in this git directory
    (`reminted`: `checkout_token.succeeds`) is the checkout's re-mint,
    which the store missed (ENG-205). A `superseded` token (B15) may be
    re-minted with the store not told (ENG-153), and a re-mint
    never removes a token: a git directory holding none (`token_here`, one
    found there) is not the checkout (E15), and one holding any is left to
    the witnesses below, the superseded token deciding only where none can
    be read (ENG-193)."""
    if token and token_here not in (None, token) and reminted and reminted():
        return True, "remint"
    if token and superseded:
        if not token_here:
            return False, "token"
    elif token:
        return token_here == token, "token"
    if last_head is not None:
        held = last_head == head_here or bool(holds([last_head]))
        return held, "last_head"
    mine = {tuple(s) for s in stamps}
    there = {tuple(s) for s in stamps_here}
    if mine and there:
        return bool(mine & there), "init_stamps"
    if confirms is not None and confirms():
        return True, "same_object"
    if token and token_here == token:
    if head is None and branch is None and location_reftable.is_stub(git_dir):
        head, _branch = location_reftable.asked_head(git_dir) or (None, None)
        return True, "token"
    return False, "nothing_observable"


def _head_at(git_dir: str, common: str, root: str | None) -> str | None:
    """The commit HEAD names in the git directory at a view's path."""
    try:
        head, _branch = _resolve_head(_Git(None, git_dir, common, root, PRIMARY))
    except (OSError, ValueError):
        return None
    return head


def view_state(
    path: str,
    kind: str,
    key: Key | None,
    token: str | None,
    *,
    last_head: str | None = None,
    stamps: Iterable[Sequence[Any]] = (),
    common_key: Key | None = None,
    superseded: bool = False,
) -> str:
    """What `path` holds now, read in this namespace: ``live`` (the
    checkout's object: its birth time, or with no birth time on one side
    `continuity` over the token (or its re-mint in the recorded `key`'s
    git directory), the last HEAD and the init stamps read there against
    the checkout's (a `superseded` one as it reads one), and
    where none of those can be read the folder's project file (F) or a
    linked worktree's object store (S, the recorded `common_key`)
    confirming the same object, decision B20),
    ``live_legacy`` (a repository at a legacy checkout's path),
    ``replaced``, ``gone`` or ``unreachable``. `path_liveness` reads a
    view with it, and the client answers the daemon's view questions with
    it."""
    state, _st, _why = _path_state(path)
    if state == "gone":
        return "gone"
    if state != "present":
        return "unreachable"
    if kind == FOLDER:
        here = object_key(path)
        git_dir = None
    else:
        git_dir = _git_dir_at(path, kind)
        here = object_key(git_dir) if git_dir is not None else None
    if here is None:
        return "replaced"
    if key is None:
        return "live_legacy" if git_dir is not None else "replaced"
    if key[:2] != here[:2]:
        return "replaced"
    if key[2] is not None and here[2] is not None:
        return "live" if key[2] == here[2] else "replaced"
    if git_dir is None:
        # A folder project: nothing but its file confirms its object.
        ok, _how = continuity(
            None,
            None,
            (),
            token_here=None,
            head_here=None,
            stamps_here=(),
            holds=lambda _commits: set(),
            confirms=lambda: _carries_project_file(path),
        )
        return "live" if ok else "replaced"
    common, linked = _common_of(git_dir)
    found = checkout_token.read(git_dir).token
    recorded = checkout_token.lineage(token, key)
    ok, _how = continuity(
        token,
        last_head,
        stamps,
        token_here=found,
        head_here=_head_at(git_dir, common, None if kind == BARE else path),
        stamps_here=_init_stamps(git_dir, linked=kind == LINKED),
        holds=RepositoryHistory(common).holds,
        confirms=lambda: linked and _same_number(object_key(common), common_key),
        superseded=superseded,
        reminted=lambda: checkout_token.succeeds(found, recorded),
    )
    return "live" if ok else "replaced"


def _carries_project_file(folder: str) -> bool:
    """Whether `folder` holds a project file that names a project (F)."""
    found = project_file.parse(Path(folder) / _PROJECT_FILE)
    return isinstance(found, project_file.ProjectFile)


def _same_number(a: Key | None, b: Key | None) -> bool:
    """Two objects with one device and inode number (birth aside)."""
    return a is not None and b is not None and a[:2] == b[:2]


def path_liveness(checkout: Checkout, view: View) -> str:
    """The `membership_records.Liveness` of this process's namespace, which the
    model reads by default: what the view's path holds now (`view_state`)
    against the checkout's recorded object, token, last HEAD and init
    stamps, so a view is live by the same witness O that keeps the
    checkout at rung 2 (design 2.2, decision B18). The read is bounded by
    `PROBE_BUDGET` (`bounded_read`, ENG-156): a path that does not answer in
    time (a hung network mount) reads ``unreachable``, unknown and never
    gone."""
    path, what, read = _liveness_read(checkout, view)
    state = bounded_read(path, what, read, PROBE_BUDGET)
    return "unreachable" if state is UNANSWERED else str(state)


def path_liveness_many(pairs: Sequence[tuple[Checkout, View]]) -> list[str | None]:
    """`path_liveness` of each (checkout, view), each read bounded by
    `PROBE_BUDGET` and read past when slow (`bounded_reads`): the model's
    batch read before its transaction (ENG-156). None where a read raised,
    for the caller to read again in its transaction, where it raises."""
    got = bounded_reads([_liveness_read(k, v) for k, v in pairs], PROBE_BUDGET)
    return [
        "unreachable" if g is UNANSWERED else None if g is NOT_READ else str(g)
        for g in got
    ]


def _liveness_read(
    checkout: Checkout, view: View
) -> tuple[str, Any, Callable[[], str]]:
    """The bounded read `path_liveness` makes: the view's path, what the
    read depends on, and the read."""
    key = checkout.object_key
    common = checkout.common_object_key
    recorded_key = None if key is None else (key.device, key.inode, key.birth)
    common_key = None if common is None else (common.device, common.inode, common.birth)
    superseded = checkout.token_superseded
    what = (
        checkout.kind,
        recorded_key,
        checkout.token,
        superseded,
        checkout.last_head,
        tuple(tuple(s) for s in checkout.stamps),
        common_key,
    )

    def read() -> str:
        return view_state(
            view.path,
            checkout.kind,
            recorded_key,
            checkout.token,
            last_head=checkout.last_head,
            stamps=checkout.stamps,
            common_key=common_key,
            superseded=superseded,
        )

    return view.path, what, read


def answer(
    question: Mapping[str, Any], answers: Mapping[str, Any], cap: Capture
) -> dict[str, Any]:
    """The client's answers to a daemon's `question` about its repository
    (design 8.7), added to the `answers` of earlier rounds: which of the
    named ids it holds, the commits of the model's rewritten-history walk
    with their fingerprints and parents, the ancestry among the commits
    the question names (`reachable_among`, one bounded traversal, only
    when asked: ENG-151; ``ancestry_bounded`` says whether its bound cut
    it short, ENG-203), the blob sample of HEAD and the
    asked commits, and the state of the named views, all read from its
    own files; each view as the daemon reads one (`bounded_reads`), a path
    that does not answer in `PROBE_BUDGET` ``unreachable``. A view whose
    read raises (an error `view_state` does not read as a state) is read
    once and its exception raised, so it fails the round, and the
    exchange with it, as one did before the views were asked together
    (review M G4); asked about more views at once, a round meets such a
    view more often. Asked to re-mint its checkout token (``remint``,
    ENG-153), it writes a fresh one under the question's policy, once per
    exchange, naming the token it replaces, unless another session's
    re-mint replaced that first (`remint_answer`, ENG-205), and answers
    the token and status, which the daemon records in the resolution's
    transaction (`AnsweredToken`); ``remint_ok`` says it answers that. It
    names back the exchange the question names (`ExchangeReads`, ENG-213),
    and runs git for tied witnesses when asked (`independent_answer`)."""
    out: dict[str, Any] = {k: v for k, v in answers.items()}
    out["remint_ok"] = True
    out["exchange"] = question.get("exchange")
    if question.get("remint") and "remint" not in out:
        out["remint"] = remint_answer(cap, question)
    history = (
        RepositoryHistory(cap.common_dir)
        if cap.common_dir and cap.state == REPO
        else None
    )
    out.update(independent_answer(question, out, history))
    asked = set(out.get("asked") or ())
    held = set(out.get("held") or ())
    wanted = [str(x).lower() for x in question.get("held") or ()]
    if wanted:
        got = history.holds_objects(wanted) if history is not None else set()
        asked |= set(wanted)
        held |= got
    out["asked"] = sorted(asked)
    out["held"] = sorted(held)
    if history is not None:
        if "walk" not in out or question.get("walk"):
            walked = dict(out.get("walk") or {})
            for sha, (fp, parents) in walk(history, cap.head, cap.ref_tips).items():
                walked[sha] = [fp, list(parents)]
            for sha in question.get("commits") or ():
                s = str(sha).lower()
                walked[s] = [history.fingerprint(s), list(history.parents(s))]
            out["walk"] = walked
        among = [str(x).lower() for x in question.get("ancestry") or ()]
        if among:
            reach = history.reachable_among(among)
            out["ancestry_of"] = sorted(reach)
            out["ancestry"] = sorted([a, d] for a, ds in reach.items() for d in ds)
            out["ancestry_bounded"] = reach.bounded
        blobs = dict(out.get("blobs") or {})
        for sha in [cap.head, *(question.get("blobs") or ())]:
            if sha:
                s = str(sha).lower()
                blobs[s] = list(history.blobs(s))
        out["blobs"] = blobs
    else:
        out.setdefault("walk", {})
        asked = {str(x).lower() for x in question.get("ancestry") or ()}
        if asked:
            # Nothing here to read: the commits asked about relate to none.
            out["ancestry_of"] = sorted(s for s in asked if _FULL_HASH.fullmatch(s))
            out["ancestry"] = []
            out["ancestry_bounded"] = False
    views = dict(out.get("views") or {})
    jobs = [
        (path, tuple(sorted(kw.items())), functools.partial(view_state, path, **kw))
        for path, kw in asked_views(question)
    ]
    states = bounded_reads(jobs, PROBE_BUDGET, raises=True)
    for (path, _what, _read), state in zip(jobs, states, strict=True):
        # A read that raised raised above; any other view not read is
        # unknown, never a sentinel's text on the wire.
        unread = state is UNANSWERED or state is NOT_READ
        views[path] = "unreachable" if unread else str(state)
    out["views"] = views
    return out


@dataclass(frozen=True)
class Exchange:
    """The daemon's reply to a hook client it cannot read for: what it
    asks next (the location token, the machine, or the answers to a
    question), and the token policy the client's capture writes under."""

    question: Mapping[str, Any] = field(default_factory=dict)

    def to_reply(self) -> dict[str, Any]:
        return dict(self.question)


# ---------------------------------------------------------------------------
# To the model
# ---------------------------------------------------------------------------


def to_location(
    cap: Capture,
    *,
    machine: str,
    session: str | None = None,
    history: Any = None,
) -> Location:
    """The `membership_records.Location` of a capture, for `machine`, with
    `history` as its reader."""
    from . import membership as mb

    def key(k: Key | None) -> mb.ObjectKey | None:
        return None if k is None else mb.ObjectKey(k[0], k[1], k[2])

    return mb.Location(
        machine=machine,
        cwd=cap.cwd,
        state=cap.state,
        root=cap.root,
        kind=cap.kind,
        git_dir=cap.git_dir,
        object_key=key(cap.object_key),
        common_object_key=key(cap.common_object_key),
        root_object_key=key(cap.root_object_key),
        head=cap.head,
        branch=cap.branch,
        ref_tips=cap.ref_tips,
        remote_keys=frozenset(cap.remote_keys),
        alias_keys=frozenset(cap.alias_keys),
        other_keys=frozenset(cap.other_keys),
        shallow=cap.shallow,
        token=cap.token,
        token_written=cap.token_written,
        token_status=cap.token_status,
        stamps=tuple(mb.InitStamp(*s) for s in cap.stamps),
        ticks=cap.ticks,
        files=tuple(
            mb.ProjectFileRef(
                id=f.id,
                name=f.name,
                dir=f.dir,
                path=f.path,
                object_key=key(f.key),
            )
            for f in cap.files
        ),
        file_tracked=cap.file_tracked,
        evicted=cap.evicted,
        detail=cap.detail,
        manifest=(
            None
            if cap.manifest is None
            else mb.Manifest(name=cap.manifest[0], entries=cap.manifest[1])
        ),
        session=session,
        history=history,
        main_tree=cap.main_tree,
    )


def _history_of(cap: Capture) -> RepositoryHistory | None:
    if cap.state != REPO or cap.evicted or not cap.common_dir:
        return None
    return RepositoryHistory(cap.common_dir)


def capture_location(
    cwd: str,
    *,
    machine: str,
    session: str | None,
    config: Config,
    budget: float = FETCH_BUDGET,
) -> Location:
    """The caller's `membership_records.Location` at `cwd` (design 3.1): the
    capture, under the token policy of `config`, for `machine`, with a
    history reader over the repository's files."""
    cap = capture(cwd, write_token=config.membership.write_token, budget=budget)
    return to_location(cap, machine=machine, session=session, history=_history_of(cap))


# ---------------------------------------------------------------------------
# The machine, once per process
# ---------------------------------------------------------------------------

_MACHINE_LOCK = threading.Lock()
_MACHINE: list[MachineIdentity] = []
_RECORDED: set[tuple[str, str]] = set()


@_caches.register
def _clear_machine() -> None:
    with _MACHINE_LOCK:
        _MACHINE.clear()
        _RECORDED.clear()


def process_machine() -> MachineIdentity:
    """This process's machine, opened once (`machine.open_machine`,
    decision D16): the daemon and each CLI process compare the facts at
    their open, and every resolution of the process uses that id."""
    with _MACHINE_LOCK:
        if not _MACHINE:
            from .machine import open_machine

            _MACHINE.append(open_machine())
        return _MACHINE[0]


def _recorded(store: Store, model: Membership, identity: MachineIdentity) -> None:
    """`Membership.record_machine` before the first resolution of this
    machine in this store, once per process."""
    key = (str(store.path), identity.id)
    with _MACHINE_LOCK:
        if key in _RECORDED:
            return
    model.record_machine(identity)
    if store._version_readback:
        # Rolled back with the read it is part of: the next one in this
        # process finds no machine recorded.
        return
    with _MACHINE_LOCK:
        _RECORDED.add(key)


# ---------------------------------------------------------------------------
# Resolution
# ---------------------------------------------------------------------------


@dataclass
class _Held:
    """A location's lock and the threads that hold it or wait for it."""

    lock: threading.Lock
    users: int = 0


_LOCKS_GUARD = threading.Lock()
_LOCKS: dict[str, _Held] = {}


@contextlib.contextmanager
def _location_lock(loc: Location) -> Iterator[None]:
    """The per-location lock of design 3.1 (E28): resolutions of one
    location in this process run one at a time, each inside the model's
    own ``BEGIN IMMEDIATE`` transaction, which re-checks the object key, so
    a process beside this one is ordered by the store's lock."""
    if loc.object_key is not None:
        name = f"{loc.machine}:{loc.object_key.device}:{loc.object_key.inode}"
    else:
        name = f"{loc.machine}:{loc.root or loc.cwd}"
    with _LOCKS_GUARD:
        held = _LOCKS.get(name)
        if held is None:
            if len(_LOCKS) >= CACHE_CAP * 4:
                # Only a lock no thread has taken (ENG-160): one taken here
                # but not yet acquired is unlocked, and evicting it let the
                # next resolution of its location mint another and run
                # beside the first.
                for stale in [k for k, v in _LOCKS.items() if not v.users]:
                    del _LOCKS[stale]
            held = _LOCKS[name] = _Held(threading.Lock())
        held.users += 1
    try:
        with held.lock:
            yield
    finally:
        with _LOCKS_GUARD:
            held.users -= 1


def _cwd_of(cwd: str | os.PathLike[str] | None) -> str | None:
    if cwd is not None:
        return os.fspath(cwd)
    try:
        return os.getcwd()
    except OSError:
        return None


def _model(
    store: Store,
    identity: MachineIdentity,
    session: str | None,
    liveness: Any = None,
    token_writer: Any = None,
) -> Membership:
    from .membership import Membership

    model = Membership(
        store,
        identity.id,
        liveness=liveness,
        token_writer=token_writer,
        session=session,
    )
    _recorded(store, model, identity)
    return model


@dataclass(frozen=True)
class Caller:
    """A resolved caller: the location read, its resolution and the model
    that decided it (whose rows a write in the same transaction joins)."""

    location: Location
    resolution: Resolution
    model: Membership

    @property
    def unread(self) -> bool:
        """Whether nothing could be read here, or the read was deferred:
        what is written now is kept apart (`home`)."""
        from .membership import DEFERRED, INDETERMINATE

        res = self.resolution
        return res.outcome in (INDETERMINATE, DEFERRED) or res.home is None

    def home(self) -> RecordHome:
        """The home of a record written now (design 2.1), inside the
        record's own transaction: the resolution's, or where nothing could
        be read or the read was deferred, the provisional project of the
        unresolved location (`Membership.unresolved_home`, decision B6),
        never global and never refused."""
        res = self.resolution
        if self.unread or res.home is None:
            return self.model.unresolved_home(
                self.location, session=self.location.session
            )
        return res.home

    def add_head_witness(self, source: str) -> None:
        """HEAD at a write (or a verify) as a witness commit of the
        caller's project (design 2.1), with its fingerprint and blob
        sample, inside the record's own transaction."""
        from .membership import GLOBAL

        res, loc = self.resolution, self.location
        if res.project is None or res.project == GLOBAL or not loc.head:
            return
        self.model.add_witness(
            res.project,
            loc.head,
            source=f"{source}@{res.checkout}" if res.checkout else source,
            history=loc.history,
        )


# ---------------------------------------------------------------------------
# Where each harness session stands (decision B24)
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class _Stand:
    """A harness session's latest hook resolution: the machine it was
    resolved under, the path it was resolved at and the resolution."""

    machine: str
    path: str
    resolution: Resolution


_STANDS_LOCK = threading.Lock()
_STANDS: dict[tuple[str, str], _Stand] = {}
#: The most sessions whose stand the process keeps; the oldest goes first.
#: A stand is one resolution; several sessions stand in one checkout, so
#: four per cached capture (ENG-160). Measured (macOS): 1,024 stands of
#: this repository's resolution, each its own copy, hold 864 KiB, and
#: keeping one at the cap (evicting the oldest) takes 0.9 µs.
STANDS_CAP = CACHE_CAP * 4


@_caches.register
def _clear_stands() -> None:
    with _STANDS_LOCK:
        _STANDS.clear()


def _keep_stand(
    store: Store, session: str | None, loc: Location, res: Resolution
) -> None:
    """Keep `res` as the latest hook resolution of `session` in `store`,
    refreshed at every hook resolution; one without a checkout leaves the
    session no stand, but one that could not be read says nothing of where
    the session is: the folder it stood in may have been deleted under it,
    and only a path that checkout holds is ever answered from a stand."""
    if session is None or res.outcome == INDETERMINATE:
        return
    key = (str(store.path), session)
    with _STANDS_LOCK:
        _STANDS.pop(key, None)
        if res.checkout is None:
            return
        while len(_STANDS) >= STANDS_CAP:
            del _STANDS[next(iter(_STANDS))]
        _STANDS[key] = _Stand(loc.machine, loc.cwd, res)


def _stand_of(store: Store, session: str | None) -> _Stand | None:
    if session is None:
        return None
    with _STANDS_LOCK:
        return _STANDS.get((str(store.path), session))


def forget_session(session: str) -> None:
    """Drop what the process keeps of where `session` stands (decision
    B24): its writes where nothing can be read are then homed as decision
    B6 homes them, until its next hook resolution."""
    with _STANDS_LOCK:
        for key in [k for k in _STANDS if k[1] == session]:
            del _STANDS[key]


def resolve_caller(
    store: Store,
    config: Config,
    cwd: str | os.PathLike[str] | None,
    *,
    session: str | None = None,
    identity: MachineIdentity | None = None,
    budget: float = FETCH_BUDGET,
) -> Caller:
    """The resolution of a caller standing at `cwd` in this process's
    namespace, with what decided it. `cwd` None is a caller with no
    location (nothing readable, I20). The machine is opened once per
    process and recorded before any resolution; the location is captured
    (cached against its signature); the ladder runs under the per-location
    lock in one ``BEGIN IMMEDIATE`` transaction (design 3.1, E28); a token
    is re-minted where the resolution asks for one (design 3.3, E21 g).
    The lines of project files that name no project (decision B1) join
    the resolution's lines. `session` is the harness session id the
    caller carries (decision B6); `identity` overrides the process's
    machine. Where nothing can be read and the session's latest hook
    resolution has a checkout with a view at that path or above it, the
    caller stands in that checkout (decision B24,
    `Membership.session_resolution`)."""
    return _caller(
        store,
        config,
        cwd,
        session=session,
        identity=identity,
        budget=budget,
        stand=_stand_of(store, session),
    )


def _caller(
    store: Store,
    config: Config,
    cwd: str | os.PathLike[str] | None,
    *,
    session: str | None,
    identity: MachineIdentity | None,
    budget: float,
    stand: _Stand | None,
) -> Caller:
    """`resolve_caller`, with the session's `stand` (None at a hook's own
    resolution, which is what the stand is refreshed from)."""
    from .membership import INDETERMINATE as _UNREADABLE
    from .membership import Location as _Location

    if identity is None:
        try:
            identity = process_machine()
        except OSError as exc:
            return _machineless(store, config, cwd, session, exc, stand)
    errors: tuple[str, ...] = ()
    cap: Capture | None = None
    if cwd is None:
        loc: Location = _Location(
            machine=identity.id,
            cwd=NO_CWD,
            state=_UNREADABLE,
            detail="the caller has no working directory",
            session=session,
        )
        where = None
    else:
        where = os.fspath(cwd)
        cap = capture(where, write_token=config.membership.write_token, budget=budget)
        errors = cap.file_errors
        loc = to_location(
            cap, machine=identity.id, session=session, history=_history_of(cap)
        )
    wrote: list[str | None] = []
    git_dir, bare = loc.git_dir, loc.kind == BARE

    def write_token(k: Checkout) -> tuple[str | None, str] | None:
        # The caller's own checkout token, in this namespace, inside the
        # resolution's transaction (ENG-153), naming its lineage (ENG-205).
        if not git_dir:
            return None
        made = checkout_token.remint(
            git_dir,
            policy=config.membership.write_token,
            bare=bare,
            replacing=k.lineage,
        )
        wrote.append(made.token)
        return made.token, made.status

    model = _model(store, identity, session, token_writer=write_token)
    if where is not None and cap is not None and _earlier_tree(model, cap):
        # The tree this capture recorded first is not the one the store saw
        # first: the record now names that one, and the cwd is read again
        # under it (ENG-206).
        forget(where)
        cap = capture(
            where,
            write_token=config.membership.write_token,
            budget=budget,
            use_cache=False,
        )
        errors = cap.file_errors
        loc = to_location(
            cap, machine=identity.id, session=session, history=_history_of(cap)
        )
        git_dir, bare = loc.git_dir, loc.kind == BARE
    if cap is not None and (broken := _unreadable_checkout(model, cap)) is not None:
        loc = to_location(
            _indeterminate(cap.cwd, broken, cap.cwd_key),
            machine=identity.id,
            session=session,
        )
    with _location_lock(loc):
        res = _resolved(model, loc, config, stand)
    if wrote and where is not None:
        forget(where)
    return Caller(loc, _with_file_errors(res, errors), model)


def _unreadable_checkout(model: Membership, cap: Capture) -> str | None:
    """Why `cap`, read as a folder outside any repository, or outside the
    project its file names, is no such folder: the cwd or a folder above it
    is where this machine's store last saw a checkout, and what named it
    there is there still and gives nothing. A linked worktree's ``.git``
    file names the place its main folder was moved from, HEAD is empty
    after a power cut, or merge marks stand in a folder project's file. Git
    walks past the first two, and a save there would count for every
    project, or, where the checkout stands inside another repository, for
    that one's. None where no checkout was seen, or its ``.git`` or project
    file is gone or no longer one (`_is_damaged`): then the folder is what it
    looks like."""
    root = normalize_path(cap.root) if cap.root else None
    # In a repository only the folders below its root: git walked past those.
    if cap.state != OUTSIDE and (
        cap.state != REPO or root is None or not inside(cap.cwd, root)
    ):
        return None
    folder = cap.cwd
    while normalize_path(folder) != root:
        for name in (".git", _PROJECT_FILE):
            entry, repository = os.path.join(folder, name), name == ".git"
            if (
                os.path.lexists(entry)
                and _seen_as(model, folder, repository)
                and _is_damaged(entry, repository)
            ):
                what = "repository" if repository else "project file"
                return f"{what} unreadable: {entry}"
        parent = os.path.dirname(folder)
        if parent == folder:
            break
        folder = parent
    return None


def _is_damaged(entry: str, repository: bool) -> bool:
    """Whether `entry`, the ``.git`` or the project file of a known checkout
    that names nothing, is one that cannot be read, not one that says there is
    no checkout here. A ``.git`` directory with no HEAD is a shell that a file
    syncer left or that something else made, no repository. A project file
    that reads well, is not empty and has no ``[project]`` table is one whose
    table the user took out. Merge marks, a wrong id and an empty file are
    damage."""
    if repository:
        head = os.path.join(entry, "HEAD")
        return not os.path.isdir(entry) or os.path.lexists(head)
    path = Path(entry)
    found = project_file.parse(path)
    if (
        not isinstance(found, project_file.ProjectFileError)
        or found.reason != "no_project_table"
    ):
        return True
    try:
        return path.stat().st_size == 0
    except OSError:
        return True


def _seen_as(model: Membership, folder: str, repository: bool) -> bool:
    """Whether `folder` is where this machine last saw a checkout, a
    repository's, or else a folder project's. One seen elsewhere since was
    moved there: what a file syncer leaves in the old place is no checkout."""
    from .membership import UNRESOLVED

    rows = model._store.membership_rows(
        "checkout_views",
        where={"machine": model.machine, "path": (path := normalize_path(folder))},
    )
    known = [model.checkout(str(row["checkout"])) for row in rows]
    kinds = {k.kind for k in known if k.views_on(model.machine)[-1].path == path}
    return bool(kinds - {FOLDER, UNRESOLVED}) if repository else FOLDER in kinds


def _earlier_tree(model: Membership, cap: Capture) -> bool:
    """Where `cap` made the first record of the working tree of a git
    directory kept apart (`Capture.tree_recorded`, ENG-206), whether this
    machine's store saw that git directory first at another tree whose
    ``.git`` file still names it: the earliest view of its checkout that
    still does, does not answer or cannot be read (`earliest_naming`,
    failing closed, ENG-217), unless the capture's own tree was seen no
    later. Then the record is made to name that tree, and True is
    returned. A checkout seen before 9.0.0rc18, which keeps no record, so
    keeps the tree it was first seen at, whichever folder naming it is
    seen first after the upgrade."""
    if not cap.tree_recorded or cap.git_dir is None or cap.object_key is None:
        return False
    # Not by device: one a remount changed must still find the views
    # (`ObjectKey.on_any_device`), each confirmed below by its `.git`.
    _dev, inode, birth = cap.object_key
    views = sorted(
        (
            v
            for k in model.checkouts()
            if k.object_key is not None and k.object_key.on_any_device(inode, birth)
            for v in k.views_on(model.machine)
        ),
        key=lambda v: (v.first_seen, v.order),
    )
    # Each view is read within a bound, side by side (`earliest_naming`).
    tree = earliest_naming([v.path for v in views], cap.root, cap.git_dir)
    if tree is None:
        return False
    pin = gitdir_pin.recorded(cap.git_dir)
    return gitdir_pin.put(cap.git_dir, tree, pin)


def _with_file_errors(res: Resolution, errors: Sequence[str]) -> Resolution:
    """`res` with the lines of the project files that name no project
    (decision B1) after its own, each written through `history.printable`
    as the model's lines quote their values (ENG-154): a file's path, or a
    client's token, may carry a line break."""
    if not errors:
        return res
    from .history import printable

    shown = [printable(e) for e in errors]
    return dataclasses.replace(
        res, lines=(*res.lines, *(e for e in shown if e not in res.lines))
    )


def _resolved(
    model: Membership, loc: Location, config: Config, stand: _Stand | None
) -> Resolution:
    """The ladder's resolution of `loc`, or where nothing could be read
    there, the session's checkout that `stand` names when a view of it
    holds the path."""
    if stand is not None:
        res = model.session_resolution(loc, stand.resolution, stand.path)
        if res is not None:
            return res
    return model.resolve(loc, strict=config.membership.strict)


def _machineless(
    store: Store,
    config: Config,
    cwd: str | os.PathLike[str] | None,
    session: str | None,
    error: OSError,
    stand: _Stand | None,
) -> Caller:
    """A caller in a process that could not open this machine's state
    directory: without the machine nothing where it stands can be keyed,
    so its location is indeterminate (decision B6), keyed on `NO_MACHINE`
    and the cwd it gave, and a write there is homed in that location's
    provisional project, never refused and never global."""
    from .membership import INDETERMINATE as _UNREADABLE
    from .membership import Location as _Location
    from .membership import Membership

    loc = _Location(
        machine=NO_MACHINE,
        cwd=NO_CWD if cwd is None else view_path(os.fspath(cwd)),
        state=_UNREADABLE,
        detail="this machine's state directory could not be opened: "
        f"{error.strerror or error}",
        session=session,
    )
    model = Membership(store, NO_MACHINE, session=session)
    with _location_lock(loc):
        res = _resolved(model, loc, config, stand)
    return Caller(loc, res, model)


def resolve_here(
    store: Store,
    config: Config,
    cwd: str | os.PathLike[str] | None,
    *,
    session: str | None = None,
    identity: MachineIdentity | None = None,
    budget: float = FETCH_BUDGET,
) -> Resolution:
    """The resolution of a caller standing at `cwd` in this process's
    namespace (the process cwd when None; `resolve_caller`)."""
    where = _cwd_of(cwd)
    return resolve_caller(
        store, config, where, session=session, identity=identity, budget=budget
    ).resolution


def _same_namespace(cap_cwd: str, key: Key | None, hostname: str | None) -> bool:
    """Whether this process reads the object the client read at its cwd,
    on the host the client named: then the client's paths are this
    process's and the daemon captures there itself."""
    if key is None:
        return False
    here = object_key(cap_cwd)
    if here is None or here[:2] != key[:2]:
        return False
    if here[2] is not None and key[2] is not None and here[2] != key[2]:
        return False
    return hostname is None or hostname == _hostname()


def resolve_hook(
    store: Store,
    config: Config,
    cwd: str | os.PathLike[str] | None,
    posted: Mapping[str, Any] | None,
    *,
    session: str | None = None,
) -> Resolution | Exchange:
    """The resolution of a hook's caller from what it posted (design 8.1,
    8.7). `posted` holds the request's ``location`` and, in later rounds,
    ``machine`` and ``answers``. With no location (an rc3 client) the
    daemon captures at `cwd`; where it reads the client's object at the
    posted cwd on the same host, it captures there itself. Otherwise the
    client's namespace is not this one: the daemon asks for the location
    token and the client's machine, then resolves from the token with the
    client answering each question of its repository (an `Exchange`
    names the next one); a re-mint is the client's to make, asked in the
    exchange and recorded in the resolution's transaction
    (`AnsweredToken`, ENG-153; read as the client's token where another
    session recorded it first, `AnsweredToken.located`, ENG-205), or after
    the final reply for a client that cannot be asked
    (`Resolution.remint_token` stays set). Each resolution is kept as the
    session's latest for the process's lifetime (decision B24), until the
    session is forgotten (`forget_session`) or crowded out. What a round
    reads and asks is kept for the next (`ExchangeReads`, ENG-213, ENG-216)."""
    raw = posted.get("location") if posted is not None else None
    if not isinstance(raw, Mapping):
        return _hooked(store, config, _cwd_of(cwd), session)
    if raw.get("state") == INDETERMINATE and raw.get("probe"):
        # The client could not read its own cwd: nothing readable (I20).
        from .membership import INDETERMINATE as _UNREADABLE
        from .membership import Location as _Location

        try:
            model = _model(store, process_machine(), session)
        except OSError:
            from .membership import Membership

            model = Membership(store, NO_MACHINE, session=session)
        detail = raw.get("detail")
        unread = _Location(
            machine=model.machine,
            cwd=str(raw.get("cwd") or cwd or ""),
            state=_UNREADABLE,
            detail=detail if isinstance(detail, str) else "cwd unreadable",
            session=session,
        )
        res = model.resolve(unread, strict=config.membership.strict)
        _keep_stand(store, session, unread, res)
        return res
    try:
        posted_key = _key(raw.get("cwd_object"))
    except ValueError:
        posted_key = None
    posted_cwd = raw.get("cwd")
    hostname = raw.get("hostname")
    if (
        isinstance(posted_cwd, str)
        and posted_cwd
        and _same_namespace(
            posted_cwd, posted_key, hostname if isinstance(hostname, str) else None
        )
    ):
        return _hooked(store, config, posted_cwd, session)
    policy = config.membership.write_token
    cap = None if raw.get("probe") else Capture.from_token(raw)
    identity = _identity_from(posted.get("machine") if posted is not None else None)
    if cap is None or identity is None:
        return Exchange({"location": True, "machine": True, "write_token": policy})
    given = posted.get("answers") if posted is not None else None
    answers: Mapping[str, Any] = given if isinstance(given, Mapping) else {}
    writer = AnsweredToken(answers, posted=isinstance(given, Mapping))
    liveness = AnsweredLiveness(answers)
    model = _model(store, identity, session, liveness=liveness, token_writer=writer)
    reads = ExchangeReads(answers, session=session, machine=identity.id)
    loc = writer.located(
        to_location(cap, machine=identity.id, session=session, history=reads.history),
        model,
    )
    try:
        with _location_lock(loc):
            res = model.resolve(loc, strict=config.membership.strict, declared=reads)
    except NeedWitnesses as need:
        return Exchange({**need.question, **reads.carried(), "write_token": policy})
    res = _with_file_errors(res, cap.file_errors)
    _keep_stand(store, session, loc, res)
    return res


def _hooked(
    store: Store, config: Config, cwd: str | None, session: str | None
) -> Resolution:
    """A hook's resolution of a caller this process reads itself, kept as
    the session's latest."""
    caller = _caller(
        store,
        config,
        cwd,
        session=session,
        identity=None,
        budget=FETCH_BUDGET,
        stand=None,
    )
    _keep_stand(store, session, caller.location, caller.resolution)
    return caller.resolution
