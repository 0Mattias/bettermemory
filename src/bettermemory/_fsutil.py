"""Filesystem helpers — fsync durability + bounded reads.

Two concerns live here, both narrow:

**Durability (`fsync_file`, `fsync_dir`, `atomic_write_bytes`).** The
small files this package writes outside the store (the key ring's key,
head, origin and binding files, the machine id, configs, and what
`export`, `export --mirror` and `log anchor --out` write where they are
told) are written `write to .tmp → rename to target`. POSIX guarantees
the rename itself is atomic, but the rename only updates the directory
entry; the page cache holding the file's bytes (and the
directory's own metadata) can still be lost on power loss between the
rename returning and the kernel flushing dirty pages. Without an
explicit fsync we can end up with a zero-byte file at the target path
after an ungraceful shutdown — the directory entry says the file
exists, the data backing it never reached disk.

* `fsync_file(fd)` — flush a file's data to disk. Cheap. The caller
  passes the open file descriptor (typically `f.fileno()` after
  `f.flush()` and before `close`).
* `fsync_dir(path)` — flush a directory's metadata so a rename inside
  it is durable. POSIX-only; on Windows you can't `open()` a directory
  for fsync and the OS handles rename durability differently anyway,
  so we no-op there.
* `atomic_write_bytes(path, data, *, mode=None, mode_before_rename=None)`
  — the full tmp+fsync+rename+fsync_dir discipline packaged as a
  one-call helper for small files held in memory as plain bytes. Two
  mutually-exclusive permission affordances: `mode` chmods AFTER the
  rename (for a payload that wants an explicit non-private bit,
  accepting the harmless world-readable instant between rename and
  chmod), `mode_before_rename` fchmods the tmp fd BEFORE the rename
  (privacy-critical 0o600 payloads — no world-readable window at the
  visible name). The privacy-critical writers route through the
  `mode_before_rename` form: the key ring (`log.py`), the machine id,
  the key lifecycle, backup bundles, the v8 mirror's memory and
  episode files and its marker, and the anchor `log anchor --out`
  writes (`cli/log_cmd.py`), so the durable-private-write discipline
  has one definition. The plain callers that pass neither mode (`config.py`'s
  default-config writer, `cli/export.py`'s `-o` output writer, the
  membership export and the service units) inherit
  `NamedTemporaryFile`'s 0o600 default, which is strictly safe
  (owner-only) for these owner-scoped files. `init.py`'s client-config
  writer passes `mode_before_rename` with the mode the file had, so a
  patched config keeps its mode; a new one is created 0o600.
  `mode` has one caller, `project_file.write` with `rebind=True`,
  which passes 0o644 for a `bettermemory.toml` the user commits into
  a working tree.

Both fsync helpers swallow `OSError` and return. fsync legitimately
fails on some pseudo-filesystems (`/proc`, certain tmpfs/overlayfs
configs, sandbox mounts) where the operation isn't supported — that's
not a corruption risk, and propagating the error would break the write
surface for test/CI/container environments without buying any
durability they actually have.

**Bounded reads (`bounded_read`, `bounded_stream_read`).** Single
point of enforcement for resource caps on input we don't trust to be
small. The 2.6.2 and 2.6.3 releases
fixed three separate unbounded-read defects (consolidate transcript,
hook transcript, llm.py contradiction clustering byte-vs-char trap);
the underlying class is one we keep producing because each call site
re-derives its own `.read(N)` discipline. Centralising it here means
the *next* time someone adds a "read this user-controlled file"
helper, the cap honours bytes (not characters), the error path is
named (`ValueError`, not OOM), and the byte-vs-char trap is impossible
because the helpers open in binary mode.

* `bounded_read(path, max_bytes)` — read a file's full contents in
  binary mode; raise `ValueError` if the file exceeds the cap or is not
  a regular file. Stat-checks the open descriptor first, so an over-cap
  file is rejected before the allocation and a FIFO or a terminal before
  a read that would block. Use for files where over-cap is a
  malformed-input signal (config, frontmatter, JSON payloads).
* `read_leading(path, limit)` — the first bytes of a regular file, one
  past the limit where it is longer, so the caller judges an over-long
  file itself. Every file of a repository is read through it: a
  repository is someone else's data, and a FIFO or a device in the place
  of one of git's files would hold a plain read for ever.
* `bounded_stream_read(stream, max_bytes)` — read up to `max_bytes`
  from an open binary stream and raise `ValueError` if the stream
  carries more. Detects over-cap by attempting one extra byte after
  the limit. Use for stdin and other unseekable streams the caller
  has already opened.

**SQLite file URIs (`sqlite_file_uri`).** An open that passes SQLite a
query parameter (``mode=ro``, ``immutable=1``) names its file by a
``file:`` URI, and `Path.as_uri` writes a Windows UNC path's server as
the URI's authority, which SQLite refuses. The one helper writes the
form SQLite takes for every absolute path on every platform.
"""

from __future__ import annotations

import contextlib
import errno
import os
import stat
import sys
import time
from collections.abc import Callable, Generator
from pathlib import Path, PurePath, PureWindowsPath
from typing import BinaryIO
from urllib.parse import quote_from_bytes


def ensure_owner_only_dir(path: Path, *, parents: bool = False) -> None:
    """Create `path` as an owner-only directory, and heal one that is not.

    The single definition of "a directory this project owns", shared by
    every caller that makes one, because 8.x's `Store.ensure` and
    `EpisodeStore` drifted apart once and the drift was silent.
    `Path.mkdir(mode=...)` applies the mode ONLY to the
    leaf it creates: with `parents=True` every intermediate directory is made
    at the caller's umask instead. That is how an episode-first write came to
    leave the memory root at 0o755 while `episodes/` underneath it was 0o700
    — and the store root is the access-control boundary SECURITY.md names,
    because a memory's FILENAME embeds the first ~43 chars of its summary, so
    a world-readable root discloses the gist of the whole store to `ls`
    whatever the 0o600 bodies say.

    So each ancestor this creates is tightened too, not just the leaf.

    The heal drops group/other bits and leaves an already-restrictive
    directory alone, so an owner who deliberately went STRICTER than 0o700
    keeps their choice. Best-effort: POSIX mode bits are meaningless on
    Windows, and a sandboxed or network filesystem can reject `chmod` on a
    directory the caller genuinely owns. In both cases the directory is still
    usable and `bettermemory security audit` reports the residual exposure
    (`bettermemory doctor` points there) — the same guard shape
    `atomic_write_bytes` uses for its fchmod.
    """
    if parents:
        # Tighten from the outermost directory this call actually creates,
        # inward. Ancestors that already existed are left alone: they are not
        # ours, and a user's ~/ is not ours to chmod.
        missing = [p for p in reversed(path.parents) if not p.exists()]
        for ancestor in missing:
            ancestor.mkdir(mode=0o700, exist_ok=True)
            _tighten_dir_mode(ancestor)
    path.mkdir(mode=0o700, exist_ok=True)
    _tighten_dir_mode(path)


def _tighten_dir_mode(path: Path) -> None:
    """Drop group/other bits from `path` when it carries any.

    Exists because `Path.mkdir(mode=...)` only applies to a directory it
    actually creates — a store that predates the explicit-0o700 change is
    still whatever the caller's umask produced (0o755 under the usual 022),
    and nothing else in the lifecycle re-checks it.
    """
    if sys.platform == "win32":  # pragma: no cover - non-unix
        return
    try:
        current = stat.S_IMODE(path.stat().st_mode)
        if current & 0o077:
            path.chmod(current & 0o700)
    except OSError:
        pass


def fsync_file(fd: int) -> None:
    """fsync a file descriptor. Best-effort — swallows OSError.

    Call after `flush()` and before `close()` on the writer. The kernel
    is free to ignore the fsync on filesystems that don't support it
    (proc, some tmpfs); we treat that as "as durable as this filesystem
    gets" rather than an error.
    """
    with contextlib.suppress(OSError):
        os.fsync(fd)


def fsync_dir(path: Path) -> None:
    """fsync a directory so a rename inside it is durable.

    POSIX requires `fsync` on the parent directory after a rename to
    guarantee the new directory entry survives a crash. On Windows you
    cannot open a directory with `os.open` for fsync, and NTFS handles
    rename ordering through its journal rather than user-issued fsync,
    so the helper is a no-op there.

    The `O_RDONLY` open is the cross-Unix portable form, with
    `O_DIRECTORY` where the platform has it so a path that is not a
    directory is never opened. Some
    filesystems (FAT, overlayfs in unprivileged user namespaces) reject
    directory fsync with EINVAL — we suppress and move on; the
    write/rename has already happened.
    """
    if sys.platform == "win32":  # pragma: no cover - non-unix
        return
    try:
        fd = os.open(str(path), os.O_RDONLY | getattr(os, "O_DIRECTORY", 0))
    except OSError:
        return
    try:
        with contextlib.suppress(OSError):
            os.fsync(fd)
    finally:
        os.close(fd)


def atomic_write_bytes(
    path: Path,
    data: bytes,
    *,
    mode: int | None = None,
    mode_before_rename: int | None = None,
) -> None:
    """Atomic, durable write of ``data`` to ``path``.

    Write-to-tmp (same parent dir, so it's on the same filesystem and
    ``os.replace`` is atomic), fsync the file, rename into place, fsync
    the parent directory. The rename is POSIX-atomic for the directory
    entry, but without the file-fsync we can end up with a renamed-but-
    empty file after power loss (the dirent exists, the bytes never
    reached disk); without the dir-fsync the rename itself isn't durable
    past a crash. Both fsyncs are best-effort — see :func:`fsync_file`
    and :func:`fsync_dir` for the platform/filesystem caveats.

    Permission control (mutually exclusive — pass at most one;
    passing both raises ``ValueError``):

    * ``mode`` — applied via ``os.chmod`` AFTER the rename. The
      chmod-after-rename affordance for a non-private payload that wants
      an explicit world- or group-readable bit: the world-readable
      instant between rename and chmod is harmless when the bytes aren't
      private. Its caller is `project_file.write` with `rebind=True`,
      which passes 0o644 for a `bettermemory.toml` the user commits. The
      config and export writers pass neither mode and inherit the
      tmp's 0o600 default (strictly safe for those owner-scoped files);
      init's client-config writer passes ``mode_before_rename`` with the
      mode the file had, and a new config gets the 0o600 default.
    * ``mode_before_rename`` — applied via ``os.fchmod`` on the tmp file
      descriptor BEFORE the rename, plus a defensive post-rename
      ``os.chmod`` fallback. Use for privacy-critical payloads (the
      0o600 key ring files, and the memory and episode files the v8
      mirror writes) so the file is never world-readable at the visible path even for an
      instant. Both the fchmod and the fallback are best-effort
      (suppressed ``OSError``); Windows has no POSIX mode bits and
      ``os.fchmod`` is absent from typeshed there, so the fchmod is
      ``sys.platform``-guarded.

    The tmp file is created via ``tempfile.NamedTemporaryFile(dir=
    path.parent, delete=False)`` so it lives on the same filesystem as
    the target (required for ``os.replace`` atomicity) and the rename
    can move it without copying. A per-process random suffix means two
    writers racing on the same target serialise on the rename rather
    than on the tmp name itself. On any failure between tmp creation
    and successful rename, the tmp file is unlinked in a ``finally``
    block so a crashed write doesn't accumulate orphan
    ``<path>.<random>.tmp`` files in the parent directory.

    The parent directory is created (``parents=True, exist_ok=True``)
    if missing — fresh-install callers write under user-home paths that
    may not exist yet on a first run (init's MCP client configs, such as
    ``~/.cursor/mcp.json`` or ``~/.config/Claude/claude_desktop_config.json``).
    NOTE the ``cli export -o`` caller is the exception: it
    pre-checks ``out_path.parent`` in ``_cli_export`` and raises
    ``FileNotFoundError`` on a missing/non-directory parent BEFORE
    reaching this helper (Y1), so a typo'd ``-o`` path surfaces a loud
    error instead of a silently-created tree — that auto-mkdir does
    not apply to the export writer even though it routes through here.
    """
    import tempfile

    if mode is not None and mode_before_rename is not None:
        raise ValueError(
            "atomic_write_bytes: pass at most one of `mode` (chmod after "
            "rename) or `mode_before_rename` (fchmod before rename); they "
            "are mutually exclusive disciplines for the same concern"
        )

    parent = path.parent
    parent.mkdir(parents=True, exist_ok=True)
    # `delete=False` is required: we rename the tmp to `path` before the
    # context manager closes it; the default `delete=True` would then
    # try to unlink the (now-renamed) original tmp path on close and
    # raise. `prefix=path.name + "."` keeps the tmp visibly associated
    # with the target file in `ls` output, which helps post-crash
    # inspection.
    tmp_file = tempfile.NamedTemporaryFile(
        dir=str(parent),
        prefix=path.name + ".",
        suffix=".tmp",
        delete=False,
    )
    tmp_path = Path(tmp_file.name)
    renamed = False
    try:
        with tmp_file as f:
            f.write(data)
            f.flush()
            # fchmod BEFORE the rename so the file carries the restricted
            # mode the moment it appears at `path` — no world-readable
            # window at the visible name. Platform-guarded (Windows has no
            # POSIX mode bits, `os.fchmod` absent from typeshed there) and
            # suppressed (sandbox filesystems may reject fchmod — a
            # permission-bit loss, not a corruption risk).
            if mode_before_rename is not None and sys.platform != "win32":
                with contextlib.suppress(OSError):
                    os.fchmod(f.fileno(), mode_before_rename)
            fsync_file(f.fileno())
        replace_atomic(tmp_path, path)
        renamed = True
        if mode_before_rename is not None:
            # Defensive post-rename chmod (belt-and-suspenders): a no-op
            # when the fchmod above succeeded, but recovers the mode if the
            # filesystem squashed it on rename (rare).
            with contextlib.suppress(OSError):
                os.chmod(path, mode_before_rename)
        elif mode is not None:
            # chmod-after-rename: see the docstring rationale. Best-
            # effort — Windows has no POSIX mode bits and some sandbox
            # filesystems reject chmod; that's not a corruption risk.
            with contextlib.suppress(OSError):
                os.chmod(path, mode)
        fsync_dir(parent)
    finally:
        # If we never renamed (write or rename raised), the tmp is an
        # orphan; clean it up so the parent directory doesn't accumulate
        # `<path>.<random>.tmp` files on every failure. Suppressed
        # because the more important error already on the way up the
        # stack shouldn't be masked by a unlink failure.
        if not renamed:
            with contextlib.suppress(OSError):
                tmp_path.unlink()


# Windows-only retry budget for `replace_atomic`. Five attempts with a
# doubling 10ms backoff caps the added latency at ~150ms before the
# original error is re-raised — long enough to outlast the millisecond-
# scale window where a racing reader still holds a handle, short enough
# that a genuine permission failure is not disguised as a hang.
_REPLACE_ATTEMPTS = 5
_REPLACE_BACKOFF_S = 0.01


def replace_atomic(src: Path, dst: Path) -> None:
    """``os.replace(src, dst)`` with a bounded, Windows-only retry.

    POSIX lets you rename over a destination that another process still
    has open — the old inode simply lives on until the last handle
    closes. Windows does not: `MoveFileEx` fails with
    ``ERROR_ACCESS_DENIED`` (5) or ``ERROR_SHARING_VIOLATION`` (32),
    both of which Python surfaces as ``PermissionError``, whenever the
    destination has an open handle. Under concurrent access that window
    is milliseconds wide and purely transient, but a bare ``os.replace``
    turns it into a hard failure in the middle of the store's
    write path.

    The observable damage was two-fold. A concurrent store mutation on
    Windows could raise ``PermissionError`` instead of the documented
    ``ConcurrentUpdateError``, so callers written against the documented
    contract crashed instead of losing the CAS cleanly. And
    ``tests/test_concurrency.py::test_mark_verified_cas_threaded_one_winner``
    flaked: its worker catches only ``ConcurrentUpdateError``, so a
    thread that died on the rename contributed no result at all and the
    assertion failed with the mystifying "expected exactly one
    stale-CAS loser, got 0". That flake red-lighted the v3.25.0 release
    run while the identical job passed on the same commit's CI run.

    **Deliberately Windows-only.** On POSIX a ``PermissionError`` from
    ``os.replace`` is never this race — it means the directory is
    genuinely not writable, or the file is immutable. Retrying there
    would add latency to a deterministic failure and delay a real
    diagnosis, so the POSIX path calls straight through.

    **Deliberately narrow.** Only ``PermissionError`` retries. ENOSPC,
    EXDEV (cross-device rename), ENOENT and friends are not transient
    and must propagate on the first attempt — a blanket ``except
    OSError`` here would mask a full disk as a slow rename. After the
    budget is spent the ORIGINAL error propagates unchanged, so a
    persistent failure still surfaces with its true type and errno.
    """
    if sys.platform != "win32":
        os.replace(src, dst)
        return

    delay = _REPLACE_BACKOFF_S
    for attempt in range(_REPLACE_ATTEMPTS):
        try:
            os.replace(src, dst)
            return
        except PermissionError:
            if attempt == _REPLACE_ATTEMPTS - 1:
                raise
            time.sleep(delay)
            delay *= 2


def read_bytes_retrying(path: Path) -> bytes:
    """``path.read_bytes()`` with `replace_atomic`'s bounded, Windows-only
    retry: the other side of the same race.

    While `replace_atomic` puts a new file over an old one, Windows refuses
    to open the name, a ``PermissionError``, for the moment the exchange
    takes. POSIX opens the old file or the new one, so it calls straight
    through, and only ``PermissionError`` retries. After the budget the
    original error propagates: a file its reader may not open still says
    so."""
    if sys.platform == "win32":
        delay = _REPLACE_BACKOFF_S
        for _ in range(_REPLACE_ATTEMPTS - 1):
            try:
                return path.read_bytes()
            except PermissionError:
                time.sleep(delay)
                delay *= 2
    return path.read_bytes()


def unlink_retrying(path: Path, still: Callable[[], bool] | None = None) -> None:
    """``os.unlink(path)`` with `replace_atomic`'s bounded, Windows-only
    retry.

    Windows refuses to remove a file while another handle holds it open
    without ``FILE_SHARE_DELETE``, which every Python ``open`` there
    does: ``ERROR_SHARING_VIOLATION`` (32), a ``PermissionError``, even
    where the handle is a reader's open for a moment. POSIX removes the
    name whatever is open, so it calls straight through, as
    `replace_atomic` does, and only ``PermissionError`` retries.

    `still`, where given, is asked after each pause and the removal given
    up when it says no: the file at `path` is no longer the one to remove
    (a claim another has taken since). After the budget the original
    error propagates."""
    if sys.platform != "win32":
        os.unlink(path)
        return

    delay = _REPLACE_BACKOFF_S
    for attempt in range(_REPLACE_ATTEMPTS):
        try:
            os.unlink(path)
            return
        except PermissionError:
            if attempt == _REPLACE_ATTEMPTS - 1:
                raise
            time.sleep(delay)
            delay *= 2
            if still is not None and not still():
                return


def bounded_read(path: Path, max_bytes: int) -> bytes:
    """Read a file's full contents in binary mode, capped at ``max_bytes``.

    Raises ``ValueError`` if the file's size exceeds the cap. The stat
    check happens before the allocation so an oversized file is
    rejected without ever loading it. Returns bytes; callers decode
    explicitly (``.decode("utf-8")`` for user-controlled text,
    ``json.loads`` for structured input).

    A stat/open failure propagates as its native ``OSError`` subclass
    (``FileNotFoundError``, ``PermissionError``, …) unchanged — NOT
    re-wrapped into a bare ``OSError``. Callers special-case the
    subclass: ``Store.restore`` / ``Store.rename_scope`` catch
    ``FileNotFoundError`` to turn a vanished-file race into a clean
    ``MemoryNotFoundError``; flattening the subclass would silently
    make those handlers dead code.

    Use for inputs where over-cap is a malformed-input signal —
    frontmatter, config files, JSON payloads. A transcript is read from
    its end by ``transcript.ReverseLines``, which budgets its own walk.

    Anything but a regular file is refused with ``ValueError`` before a
    byte is read: a FIFO, or a link to ``/dev/stdin`` or ``/dev/tty``, has
    no size to cap and would block the read until a writer or the terminal
    ends it (a repository can ship a settings file that is such a link).
    The open is non-blocking (``O_NONBLOCK`` where the platform has it), so
    opening a FIFO with no writer returns at once; the type is read from
    the open descriptor, so the file checked is the file read.
    """
    flags = os.O_RDONLY | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_BINARY", 0)
    fd = os.open(path, flags)
    try:
        opened = open(fd, "rb", closefd=True)
    except BaseException:
        os.close(fd)  # a folder: `open` refuses it and leaves it open
        raise
    with opened as fh:
        found = os.fstat(fh.fileno())
        if not stat.S_ISREG(found.st_mode):
            raise ValueError(f"{path}: not a regular file; not read")
        if found.st_size > max_bytes:
            raise ValueError(
                f"{path}: file size {found.st_size} exceeds cap {max_bytes} bytes"
            )
        return fh.read(max_bytes)


_READ_CHUNK = 1 << 16


def read_leading(
    path: str | bytes | os.PathLike[str], limit: int, *, follow: bool = True
) -> bytes:
    """Up to ``limit + 1`` leading bytes of the regular file `path`, so a
    caller can tell a file longer than `limit` apart. With `follow` False a
    symbolic link fails with ELOOP instead of being read through. A
    directory raises IsADirectoryError and any other kind of file an
    OSError; the open does not block, so a FIFO fails instead of waiting
    for a writer. Windows refuses to open a directory at all, with
    PermissionError where POSIX opens it and the stat below tells it: a
    directory there raises IsADirectoryError too, so a caller reads a
    directory where a ref's file would be as git reads it on every
    platform (`githead._lookup`: no loose file)."""
    flags = (
        os.O_RDONLY
        | getattr(os, "O_CLOEXEC", 0)
        | getattr(os, "O_BINARY", 0)
        | getattr(os, "O_NONBLOCK", 0)
    )
    if not follow:
        flags |= getattr(os, "O_NOFOLLOW", 0)
    try:
        fd = os.open(path, flags)
    except PermissionError:
        if _is_directory(path, follow=follow):
            raise IsADirectoryError(errno.EISDIR, os.strerror(errno.EISDIR)) from None
        raise
    try:
        mode = os.fstat(fd).st_mode
        if stat.S_ISDIR(mode):
            raise IsADirectoryError(errno.EISDIR, os.strerror(errno.EISDIR))
        if not stat.S_ISREG(mode):
            raise OSError(errno.EINVAL, "not a regular file")
        chunks: list[bytes] = []
        size = 0
        while size <= limit:
            chunk = os.read(fd, min(_READ_CHUNK, limit + 1 - size))
            if not chunk:
                break
            chunks.append(chunk)
            size += len(chunk)
    finally:
        os.close(fd)
    return b"".join(chunks)


#: SF_DATALESS in macOS' ``<sys/stat.h>``.
_SF_DATALESS = 0x40000000
#: FILE_ATTRIBUTE_RECALL_ON_OPEN and FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS in
#: Windows' ``winnt.h``: the two marks of a cloud placeholder.
_WINDOWS_RECALL = 0x00040000 | 0x00400000


def held_elsewhere(st: os.stat_result) -> bool:
    """Whether a file provider holds the data of the file `st` is the
    ``stat`` of elsewhere, so that a read of it would wait on a download
    (design 3.1, D19)."""
    return bool(
        getattr(st, "st_flags", 0) & _SF_DATALESS
        or getattr(st, "st_file_attributes", 0) & _WINDOWS_RECALL
    )


def _is_directory(path: str | bytes | os.PathLike[str], *, follow: bool) -> bool:
    """Whether `path` is a directory, through a symbolic link only with
    `follow`; False where it cannot be stated."""
    try:
        status = os.stat(path) if follow else os.lstat(path)
    except (OSError, ValueError):
        return False
    return stat.S_ISDIR(status.st_mode)


# Module-level guard so the "Windows lock fell back to in-process only"
# warning is emitted at most once per process. Pre-3.0.0 the Windows
# branch was a silent no-op; that's a real cross-process correctness
# gap (two MCP processes pointed at the same memory directory could
# race writes), so any fallback path is at least visible in the
# logs now.
_FLOCK_WARNED = False

#: How long `flock_excl`'s Windows branch waits for a contended lock
#: before it raises TimeoutError. A constant since 9.0.0rc20, when the
#: BETTERMEMORY_FLOCK_TIMEOUT variable that overrode it stopped being
#: read; a test that needs a shorter wait patches this name.
FLOCK_TIMEOUT_SECONDS = 30.0


@contextlib.contextmanager
def flock_excl(
    path: Path, *, lock_suffix: str = ".lock"
) -> Generator[None, None, None]:
    """Cross-process exclusive lock on a sidecar lockfile next to ``path``.

    THE TWO PLATFORM BRANCHES WAIT DIFFERENTLY, and the difference is
    the thing to carry away: the POSIX acquire blocks with no deadline,
    the Windows acquire gives up with ``TimeoutError``. Neither
    branch's wording about waiting transfers to the other — a caller
    documenting its own lock wait has to say which one it means.

    POSIX path: ``fcntl.flock(fd, LOCK_EX)`` on ``<path><lock_suffix>``.
    The lockfile is created (or opened) at ``path.with_suffix(suffix +
    lock_suffix)`` and held under ``LOCK_EX`` for the duration of the
    ``with`` block. That acquire is BLOCKING AND UNBOUNDED: plain
    ``LOCK_EX`` with no ``LOCK_NB``, no retry loop and no deadline
    check, so contention alone does not end the wait — it lasts as
    long as the current holder keeps the lock.
    ``FLOCK_TIMEOUT_SECONDS`` does NOT bound this path; it is
    read only by ``_flock_windows``. A caller that cannot afford an
    open-ended wait has to impose its own bound above this helper,
    because this branch offers none.

    The lockfile is NOT unlinked on release — see the
    2.6.3 audit note: ``flock`` identity is per-inode; unlinking on
    release lets a third opener race in between the holder's
    ``os.open`` and a fresh ``O_CREAT``, ending up with two holders on
    different inodes that both believe they own the lock. Persisting
    the 0-byte lockfile keeps every ``os.open(lock_path, O_CREAT)``
    on the same inode so the flock actually serialises.

    ``lock_suffix`` exists for callers locking a file bettermemory does
    NOT own. The default ``<path>.lock`` name is a common convention:
    on a foreign-owned file (a client's ``~/.claude.json``) it can
    COLLIDE with the owner's own locking protocol — Claude Code takes a
    proper-lockfile mkdir-style DIRECTORY lock at exactly
    ``<config>.lock``, so a persistent regular file there wedges the
    client's lock acquisition (mkdir → EEXIST) and its stale-lock
    cleanup (rmdir → ENOTDIR) until the file is hand-deleted, while the
    client's live lock directory makes our ``os.open`` die with EISDIR.
    Such callers pass a bettermemory-namespaced suffix (e.g.
    ``".bettermemory.lock"``) so the sidecar can never squat on a name
    another protocol owns. Files under bettermemory's own directories
    keep the default.

    Windows path (audit H3): ``msvcrt.locking(fd, LK_NBLCK, 1)`` on
    the same sidecar lockfile, with a retry-with-exponential-backoff
    loop because ``LK_NBLCK`` is non-blocking and raises ``OSError``
    on contention. Pre-3.0.0 this branch was a silent ``yield`` no-op
    — two MCP processes on Windows pointed at the same memory
    directory could race writes and corrupt files with no warning.
    ``msvcrt.locking`` is the closest Windows analog: it's a
    cross-process byte-range advisory lock on the file, and locking
    a single byte (offset 0, length 1) gives whole-file mutual
    exclusion in practice for our usage. The non-blocking variant
    plus a retry loop avoids the dead-process-holds-the-lock failure
    mode that the blocking variant exhibits. UNLIKE THE POSIX BRANCH
    ABOVE, this wait IS bounded: once the deadline passes with the
    lock still contended the loop stops retrying and raises
    ``TimeoutError`` instead of yielding. Default timeout is
    30 seconds (``FLOCK_TIMEOUT_SECONDS``, a constant since 9.0.0rc20);
    backoff caps at 100ms per sleep.

    If the Windows branch can't load ``msvcrt`` (extremely unusual —
    it ships with CPython) or the lockfile can't be created at all,
    the helper falls back to an in-process-only yield and emits a
    one-shot ``logger.warning`` so the regression is visible in
    operator logs. Pre-3.0.0 the no-op was permanent and silent.

    The lockfile is created with ``0o600`` mode (POSIX) or default
    Windows mode bits (Windows ignores POSIX bits anyway), so it is
    never world-readable on POSIX hosts.

    This is the SINGLE definition. ``log.py`` (the key ring's head,
    origin and binding files) and ``backup.py`` both take their locks
    through it, so a future fix to the locking discipline lands in one
    place — see the 2.6.3 pattern-generalization audit note.
    """
    path.parent.mkdir(parents=True, exist_ok=True)
    lock_path = path.with_suffix(path.suffix + lock_suffix)

    if sys.platform == "win32":  # pragma: no cover - non-unix in CI
        yield from _flock_windows(lock_path)
        return

    import fcntl

    fd = os.open(lock_path, os.O_CREAT | os.O_RDWR, 0o600)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        try:
            fcntl.flock(fd, fcntl.LOCK_UN)
        finally:
            os.close(fd)


def _flock_windows(
    lock_path: Path,
) -> Generator[None, None, None]:  # pragma: no cover - non-unix in CI
    """Windows-only exclusive lock helper for ``flock_excl``.

    Yields once the lock is held; releases on context exit. Splits out
    so the POSIX branch in ``flock_excl`` reads naturally and so the
    Windows-specific imports (``msvcrt``) don't pollute module-load
    on POSIX hosts.

    The retry loop spaces attempts with capped exponential backoff so
    short-lived contention doesn't burn CPU and long-held locks don't
    hammer the lockfile. The timeout is intentionally generous (30s
    default) — bettermemory writes are interactive in nature; if
    nothing has progressed in 30 seconds the right behaviour is to
    surface an error to the caller rather than spin indefinitely.

    That deadline is specific to THIS branch. ``flock_excl``'s POSIX
    path takes a blocking ``fcntl.flock(fd, LOCK_EX)`` with no
    deadline of any kind, so this timeout does not describe how long a
    POSIX caller can be made to wait.
    """
    import logging
    import time

    global _FLOCK_WARNED

    try:
        import msvcrt
    except ImportError:
        if not _FLOCK_WARNED:
            _FLOCK_WARNED = True
            logging.getLogger("bettermemory._fsutil").warning(
                "flock_excl: msvcrt unavailable on this Windows interpreter; "
                "cross-process locking is disabled. Concurrent writers may "
                "corrupt files. Falling back to in-process-only yield."
            )
        yield
        return

    timeout = FLOCK_TIMEOUT_SECONDS

    try:
        fd = os.open(str(lock_path), os.O_CREAT | os.O_RDWR)
    except OSError:
        if not _FLOCK_WARNED:
            _FLOCK_WARNED = True
            logging.getLogger("bettermemory._fsutil").warning(
                "flock_excl: cannot open lockfile %s on Windows; "
                "cross-process locking is disabled. Concurrent writers may "
                "corrupt files.",
                lock_path,
            )
        yield
        return

    try:
        deadline = time.monotonic() + timeout
        backoff = 0.005  # 5ms initial
        acquired = False
        while True:
            try:
                # LK_NBLCK: non-blocking exclusive lock on 1 byte at
                # the current file position. Raises OSError on
                # contention. The byte-range is the conventional
                # whole-file proxy for advisory locks on Windows.
                msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)  # type: ignore[attr-defined,unused-ignore]
                acquired = True
                break
            except OSError:
                if time.monotonic() >= deadline:
                    raise TimeoutError(
                        f"flock_excl: could not acquire {lock_path} within "
                        f"{timeout:.1f}s"
                    )
                time.sleep(backoff)
                # Cap at 100ms — keeps the retry interval bounded so a
                # long-held lock doesn't spin out to multi-second sleeps
                # that hide a lock that JUST released.
                backoff = min(backoff * 2, 0.1)
        try:
            yield
        finally:
            if acquired:
                try:
                    # Release the same byte we locked. Errors here
                    # would orphan the lock; suppress and log via the
                    # close path so the process can continue.
                    msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)  # type: ignore[attr-defined,unused-ignore]
                except OSError:
                    pass
    finally:
        try:
            os.close(fd)
        except OSError:
            pass


def bounded_stream_read(stream: BinaryIO, max_bytes: int) -> bytes:
    """Read up to ``max_bytes`` from an open binary stream.

    Raises ``ValueError`` if the stream carries more than the cap.
    Detection works by reading ``max_bytes + 1``: if the read returns
    exactly that many bytes, the stream has more available and the
    input is over-cap. The +1 byte is discarded on the error path.

    Use for unseekable streams the caller has opened — typically
    ``sys.stdin.buffer`` in CLI entry points where a pipe writer
    upstream might misbehave or stream gigabytes by accident.
    """
    raw = stream.read(max_bytes + 1)
    if len(raw) > max_bytes:
        raise ValueError(f"stream input exceeds cap {max_bytes} bytes")
    return raw


def sqlite_file_uri(path: PurePath) -> str:
    """The SQLite ``file:`` URI naming the absolute path ``path``, for
    ``sqlite3.connect(uri, uri=True)`` with the caller's query (``mode=ro``,
    ``immutable=1``, ``mode=rw``) appended after a ``?``. Every opener that
    hands SQLite a query parameter builds its URI here: `store_keys._store_id_at`
    (the key ring binding check), `store_schema.connect_read_only` (the
    read-only commands' open and the audit's meta read),
    `backup._read_only_uri` and the daemon's store-moved check
    (`daemon._tell_successor`).

    `Path.as_uri` is not that URI on Windows. It writes a UNC path's server
    as the URI's authority, ``\\\\server\\share\\d\\memory.sqlite`` giving
    ``file://server/share/d/memory.sqlite``, and SQLite takes only an empty
    or ``localhost`` authority: "Any other authority results in an error"
    (https://www.sqlite.org/uri.html, section 3), here SQLITE_ERROR
    ``invalid uri authority: server``. A store on a network share resolves
    to a UNC path, so every one of those reads failed on it. An admin share
    on this host was worse: ``\\\\localhost\\C$\\d`` gave
    ``file://localhost/C%24/d``, whose ``localhost`` authority SQLite
    accepts and drops, opening ``/C$/d`` on the current drive, another file.

    The forms, by the path's flavour:

    * POSIX: ``file://`` and the path's filesystem bytes, percent-encoded:
      ``/home/a b/memory.sqlite`` is ``file:///home/a%20b/memory.sqlite``.
      Byte for byte what `Path.as_uri` writes.
    * A Windows drive path: an empty authority and the drive as the path's
      first segment, ``C:\\a b\\memory.sqlite`` giving
      ``file:///C:/a%20b/memory.sqlite``, the ``/X:/`` section 3.1 reads as
      the drive. Byte for byte what `Path.as_uri` writes.
    * Any other Windows path, a UNC path first: an empty authority and the
      whole path, slashes forward, in the path part:
      ``\\\\server\\share\\d\\memory.sqlite`` gives
      ``file:////server/share/d/memory.sqlite``. The documentation shows no
      UNC URI; the comment in ``sqlite3ParseUri`` (src/main.c) names this
      one, ``file:////host/path``, as the correct URI for the UNC name
      ``//host/path``. Nothing stands between the second and third slash,
      so the authority is empty whether or not SQLite was built with
      SQLITE_ALLOW_URI_AUTHORITY, and the Windows VFS is handed
      ``//server/share/d/memory.sqlite``, which `GetFullPathNameW` reads
      as the UNC path. A verbatim (``\\\\?\\C:\\d``) or device
      (``\\\\.\\C:\\d``) path takes the same form, ``file:////%3F/C%3A/d``
      and ``file:////./C%3A/d``: a device path spelled with forward
      slashes, which Windows reads as the device path it names and
      normalizes as it does every device path but one spelled exactly
      ``\\\\?\\``. Python 3.14's `Path.as_uri` drops a verbatim prefix
      instead (``file:///C:/d``), the one path on a drive letter whose URI
      here is not `as_uri`'s there. The prefix is kept: `Path.resolve`
      keeps it only where it was given or where the name without it does
      not reach the same file (one past MAX_PATH, say). A Windows test
      opens a store through the verbatim form at every site and through
      the device form directly.

    The encoding is `urllib.parse.quote_from_bytes`, as `Path.as_uri`'s:
    every byte but ASCII letters, digits, ``_.-~`` and ``/`` is written
    ``%HH``, from the UTF-8 of a Windows path and the filesystem encoding of
    a POSIX one. That covers the three characters SQLite's parser reads as
    syntax inside a path: ``?`` starts the query, ``#`` the fragment, and
    ``%`` an escape, so a directory named ``a%41`` written plainly would
    open ``aA``. SQLite decodes every ``%HH`` in the path before the VFS
    sees it (https://www.sqlite.org/c3ref/open.html, "URI Filenames").

    Raises ValueError on a relative path, as `Path.as_uri` does: an
    authority, even an empty one, names an absolute path."""
    if not path.is_absolute():
        raise ValueError(
            f"{str(path)!r} is relative; a file: URI names an absolute path"
        )
    if not isinstance(path, PureWindowsPath):
        return "file://" + quote_from_bytes(os.fsencode(path))
    posix = path.as_posix()
    drive = path.drive
    if len(drive) == 2 and drive[1] == ":":
        posix, prefix = posix[2:], f"file:///{drive}"
    else:
        prefix = "file://"
    # `os.fsencode` on Windows: UTF-8, a lone surrogate NTFS allows passed
    # through rather than refused.
    return prefix + quote_from_bytes(posix.encode("utf-8", "surrogatepass"))


__all__ = [
    "atomic_write_bytes",
    "bounded_read",
    "bounded_stream_read",
    "flock_excl",
    "fsync_dir",
    "fsync_file",
    "read_bytes_retrying",
    "replace_atomic",
    "sqlite_file_uri",
    "unlink_retrying",
]
