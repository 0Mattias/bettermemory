"""The daemon's client side: the state file, the health probe, starting and
stopping a daemon, and the three hook commands.

Standard library only, on purpose. A hook is a process the harness spawns
on every turn, so the whole cost of this module is what the hook pays on
top of the interpreter: `import json, urllib.request, socket` measures
about 26 ms on the author's machine against 316 ms for `import mcp`.
`_entry.main` dispatches the hook words to `hook_main` before anything
heavier is imported, and `tests/test_hook_client.py` checks the path with
`-X importtime`. Each hook posts where its caller stands (the probe of
`_location_probe`, design 8.1), a module on ``errno``, ``os`` and
``socket`` alone; where the daemon cannot read that path, its reply asks,
and the client captures its location in its own namespace, writes the
checkout token there, and answers the daemon's questions about its
repository from its own files (`_membership_rounds`, design 8.7).
`location` and the modules it imports (`checkout_token`, `project_file`,
`gitobjects`, `githead`, `gitfile_rule`, `gitconfig`, `gitdir_pin`,
`_fsutil`) are standard library only, and they and `machine` are
imported only in that exchange: a hook whose reply asks nothing loads
none of them.

Before it starts a daemon, a hook refuses the store every opener refuses
before it opens one: a store inside a backup bundle (`backup.bundle_
refusal`) and a store a restore holds or did not finish (`restore_lock.
restore_state`), each read here from the files with the standard
library, so no daemon is spawned only to exit on it (`_store_refusal`,
a module of its own to keep this one under the package's 2,000-line
bound). `tests/test_hook_client.py` holds both readings equal to the
modules they copy.

One daemon per store. The state file is named after the store it serves
(`daemon-<sha256(store path)[:16]>.json` under the state directory), so a
project with its own `.claude-memory` gets its own daemon and the CLI,
the shim and the hooks all find the one that serves the store they
resolved. The state directory is `BETTERMEMORY_STATE_DIR` when set, else
the user's state directory; every test and bench sets the variable so a
daemon it starts stays under its own directory.

A client trusts no listener for answering on the state file's port. The
file outlives a daemon killed or crashed (only a clean stop removes it),
127.0.0.1 ports are shared by every account on the host, and a hook
posts the user's prompt, cwd and transcript path to whatever answers
there and prints its reply into the model's context. So wherever a
client decides that a daemon answers, before it posts a payload or
signals a pid, it sends ``/health`` a fresh nonce and checks the reply's
proof against the token in the state file (`identify`): only the daemon
that wrote the file holds that token. A reply without a proof is never
the daemon's, whatever pid and store it repeats (`proves`). Anything
else answering there is someone else's:
nothing is posted to it, its pid is never signalled, and a daemon is
started beside it, which binds another port when that one is held.

The token itself goes only down a connection whose listener has just
proven, on that same connection, that it holds it (`post`, through
`_proven_connection`): a daemon that crashed after `identify` and a
listener that took its port before the post get the post's health
request and nothing else. A TCP connection cannot change peers, so the
proof, made per connection, leaves no moment in which the token could
reach another process; the shim's connection pool proves each
connection it opens the same way (`shim._ProvingBackend`).
"""

from __future__ import annotations

import contextlib
import functools
import hashlib
import hmac
import http.client
import io
import json
import os
import re
import secrets
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request
from collections.abc import Iterator, Mapping, Sequence
from pathlib import Path
from types import MappingProxyType
from typing import Any, NamedTuple, TypeGuard

STATE_DIR_ENV = "BETTERMEMORY_STATE_DIR"
#: The path variables a starting daemon resolves (`config.ENV_DIR_OVERRIDE`
#: and `config.KEYS_DIR_ENV`, spelled here so a hook imports no config;
#: tests/test_daemon_lifecycle.py pins them equal). `_spawn` hands them to
#: the child absolute, since the child does not run where its parent stands.
_STORE_DIR_ENV = "BETTERMEMORY_DIR"
_KEYS_DIR_ENV = "BETTERMEMORY_KEYS_DIR"
_PATH_ENVS: tuple[str, ...] = (_STORE_DIR_ENV, _KEYS_DIR_ENV)
DEFAULT_PORT = 7397
HOST = "127.0.0.1"
HEALTH_PATH = "/health"
SHUTDOWN_PATH = "/api/v1/admin/shutdown"
HOOK_PATH = "/api/v1/hook/"


# The daemon is on 127.0.0.1, and nothing between this client and it may
# see a request: `post` carries the bearer token and the hook payloads.
# `urllib.request.urlopen` consults http_proxy (and its kin) even for a
# loopback address unless no_proxy names it, so `health` goes through an
# opener with no proxy handler at all, and `post` speaks `http.client` to
# the port itself, which consults none.
_LOOPBACK = urllib.request.build_opener(urllib.request.ProxyHandler({}))

#: The query parameter ``GET /health`` reads a client's nonce from, and the
#: nonces it answers a proof for: 32 to 128 hex digits, so a proof is never
#: computed over a value short enough to have been seen before.
HEALTH_NONCE_PARAM = "nonce"
_NONCE = re.compile(r"[0-9a-fA-F]{32,128}")
#: What the proof's MAC covers ahead of the nonce, so the token's MAC over
#: a health nonce can never stand for its MAC over anything else.
_PROOF_CONTEXT = b"bettermemory-health-v1:"
#: The key a daemon that answers the proof writes into its state file
#: (`daemon.serve`, 9.0.0rc12 on), with the proof's version, 1. This client
#: reads no reply without a proof as the daemon's, whatever the state file
#: holds (`proves`): the pid and the store a daemon reports at ``/health``
#: are no secret, since the route answers them to any process on the host
#: without the token. The key is still written for the clients of rc12 and
#: rc13, which take a reply without a proof for a daemon from before the
#: proof at the port of a state file that lacks it.
PROOF_STATE_KEY = "health_proof"
#: The most of a ``/health`` reply a connection's proof reads
#: (`proof_failure`), for a hook's post and the shim's pool alike: a
#: daemon's is a few hundred bytes, a few more per saved orphan store it
#: lists.
PROOF_REPLY_CAP = 1 << 16

#: The hook words `_entry.main` routes here. The three 8.x names are
#: aliases of the events the daemon serves, so an installed hooks.json
#: keeps working across the 9.0.0 upgrade.
HOOK_WORDS: frozenset[str] = frozenset(
    {"hook", "session-start", "audit-turn", "prompt-recall"}
)
HOOK_EVENTS: tuple[str, ...] = ("session-start", "stop", "prompt", "pre-tool")
_ALIASES = {
    "session-start": "session-start",
    "audit-turn": "stop",
    "prompt-recall": "prompt",
}

#: The store's file name, `config.STORE_FILENAME` spelled here so a hook
#: can name the store without importing the config module;
#: tests/test_hook_client.py pins the two equal.
STORE_FILENAME = "memory.sqlite"

#: How long a hook waits for a daemon to answer after starting one: inside
#: the shortest harness timeout a hook has (`HOOK_HARNESS_TIMEOUT_SECONDS`).
START_TIMEOUT_SECONDS = 8.0
#: The same wait for `bettermemory up` and the shim, which no hook timeout
#: bounds (ENG-352). On a starved machine a healthy daemon answered 11 to
#: 21 s after its start, past the hooks' bound: `up` then exited 1 beside a
#: daemon that served a moment later, and the shim served the session in
#: process. The wait ends when the daemon answers or exits, so only a slow
#: or a hung one spends it. It stays under the 30 s Claude Code gives a
#: server to connect, with the time the in-process fallback needs.
SERVER_START_TIMEOUT_SECONDS = 20.0
HOOK_TIMEOUT_SECONDS = 15.0
#: The timeout the plugin's hooks.json gives each hook (`HOOK_EVENTS`), in
#: seconds: Claude Code kills the hook's process at it. The one place the
#: manifest and the hook share; tests/test_plugin.py pins the manifest to
#: it, and `hook_budget_seconds` reads it.
HOOK_HARNESS_TIMEOUT_SECONDS: Mapping[str, float] = MappingProxyType(
    {"session-start": 20.0, "stop": 30.0, "prompt": 10.0, "pre-tool": 10.0}
)
#: What a hook body leaves of its harness timeout for this client's start
#: (uvx, the daemon's proof) and the reply's way back, in seconds.
HOOK_MARGIN_SECONDS = 2.0


def hook_budget_seconds(event: str) -> float:
    """The seconds a hook body for `event` has for its store rows, from its
    start: the harness's timeout for the hook (`HOOK_HARNESS_TIMEOUT_SECONDS`)
    or this client's wait for the daemon's reply (`HOOK_TIMEOUT_SECONDS`),
    the shorter, less `HOOK_MARGIN_SECONDS`. 8 s for the prompt hook."""
    harness = HOOK_HARNESS_TIMEOUT_SECONDS.get(event, HOOK_TIMEOUT_SECONDS)
    return max(0.0, min(harness, HOOK_TIMEOUT_SECONDS) - HOOK_MARGIN_SECONDS)


#: How long `shutdown_daemon` waits for a daemon to release the store
#: after the shutdown endpoint answered, before it falls back to a
#: signal, and how long it then waits again: the part of a stop the daemon
#: bounds itself, `daemon.GRACEFUL_SHUTDOWN_SECONDS` (20 s for the
#: requests in flight) plus `daemon.WORKERS_CLOSE_SECONDS` (10 s for the
#: workers' join, every pool under one deadline), after which it
#: interrupts what still runs. A job in a step the interrupt does not
#: reach (`UNINTERRUPTED_STEP_SECONDS`) holds the stop past that, and the
#: daemon gives the lock back only once its workers have ended; the second
#: wait covers that step. tests/test_daemon_lifecycle.py pins the sum and
#: the cover. A daemon with nothing in flight stops in milliseconds.
SHUTDOWN_TIMEOUT_SECONDS = 30.0
#: The longest step a daemon worker's job can be in, once the stop
#: interrupts it, that the interrupt does not reach: a git call, which ends
#: at `location_git._GIT_TIMEOUT_SECONDS` (20 s), longer than a wait for
#: another writer's lock, which ends at the pool's busy timeout
#: (`store.HOOK_BUSY_TIMEOUT_SECONDS`, `store.TOOL_BUSY_TIMEOUT_SECONDS`,
#: 5 s). A job that goes on to another such step after it holds the stop
#: longer; the supervisor's kill is the hard bound
#: (`service_units.STOP_TIMEOUT_SECONDS`). tests/test_service_units.py
#: pins it to those timeouts.
UNINTERRUPTED_STEP_SECONDS = 20.0
_POLL_SECONDS = 0.02
#: The most of the harness's stdin a hook reads. A payload carries the whole
#: file a Write is about to make or a whole pasted log, so it is much more than
#: what is posted: of a tool call only the fields the daemon reads, and of a
#: long text its two ends (`_POSTED_TEXT_CHARS`).
_STDIN_CAP_BYTES = 64 << 20
#: The most characters of a prompt or a reply that go to the daemon. The probe
#: reads the first and the last 1,000 of a prompt.
_POSTED_TEXT_CHARS = 150_000
_STATE_KEYS = ("pid", "port", "token", "version", "store", "started")

#: The exit status of a daemon that found its store already served: another
#: process holds the store's lock (`acquire_lock`). EX_TEMPFAIL, so it reads
#: apart from a daemon that failed to start (status 1, or whatever the
#: interpreter exits with).
DAEMON_HELD_STATUS = 75
#: How long a starting daemon waits for the store's lock before it gives
#: up: long enough for a daemon just asked to stop (a version replaced, a
#: `down`) to finish exiting, short enough that a second daemon started
#: beside a serving one leaves promptly.
LOCK_WAIT_SECONDS = 2.0


# ---------------------------------------------------------------------------
# The state file
# ---------------------------------------------------------------------------


def resolve_state_dir() -> Path:
    """`BETTERMEMORY_STATE_DIR` when set, else the user's state directory."""
    override = os.environ.get(STATE_DIR_ENV)
    if override:
        return Path(override).expanduser()
    from ._paths import app_folder

    return app_folder("state")


def _folded_entry(directory: str, name: str, entries: list[str]) -> str | None:
    """The entry of ``directory`` that ``name`` reaches under another
    spelling (another case, or another Unicode normalization, on a
    directory that folds them: macOS's default volumes, a FAT, exFAT or SMB
    mount), or None when ``name`` reaches nothing there. Told by the entry
    being the same file as ``name`` (`os.lstat`'s device and inode)."""
    import unicodedata

    def folded(text: str) -> str:
        return unicodedata.normalize("NFC", text).casefold()

    try:
        reached = os.lstat(os.path.join(directory, name))
    except OSError:
        return None
    for entry in entries:
        if folded(entry) != folded(name):
            continue
        try:
            found = os.lstat(os.path.join(directory, entry))
        except OSError:
            continue
        if (found.st_dev, found.st_ino) == (reached.st_dev, reached.st_ino):
            return entry
    return None


@functools.lru_cache(maxsize=64)
def canonical_store_path(store_path: str) -> str:
    """The one spelling of the store file `store_path` that the daemon's
    file names are derived from (`state_file_for`), so that two spellings
    of one store share one daemon lock, spawn lock and state file, and two
    clients that spell it apart cannot start two daemons on it (ENG-93).

    `os.path.realpath` (no symbolic link, no ``..``), then, on POSIX, each
    component spelled as its directory lists it, where that directory folds
    case or normalization (`_folded_entry`); on Windows `realpath` already
    gives the case the volume holds. A component that is not there, and
    everything under it, is kept as spelled, as is one under a directory
    this user cannot list. A spelling that is already canonical keeps the
    name it had before this rule, so a daemon of the release before finds
    and is found under the same file names. Cached per process: the store
    path is one per process for a client, and the walk lists a directory
    per component."""
    real = os.path.realpath(store_path)
    if sys.platform == "win32":
        return real
    anchor, *parts = Path(real).parts
    current = anchor
    for index, name in enumerate(parts):
        try:
            entries = os.listdir(current)
        except OSError:
            return os.path.join(current, *parts[index:])
        if name not in entries:
            spelled = _folded_entry(current, name, entries)
            if spelled is None:
                return os.path.join(current, *parts[index:])
            name = spelled
        current = os.path.join(current, name)
    return current


def state_file_for(state_dir: Path, store_path: Path | str) -> Path:
    """The state file of the daemon that serves `store_path`, named after
    the store path's canonical spelling (`canonical_store_path`); its lock,
    spawn lock and log are named after it."""
    canonical = canonical_store_path(os.fspath(store_path))
    digest = hashlib.sha256(canonical.encode("utf-8")).hexdigest()[:16]
    return Path(state_dir) / f"daemon-{digest}.json"


def log_file_for(state_dir: Path, store_path: Path | str) -> Path:
    return state_file_for(state_dir, store_path).with_suffix(".log")


def read_state(state_dir: Path, store_path: Path | str) -> dict[str, Any] | None:
    """The state file's contents, or None when it is absent or malformed."""
    return read_state_file(state_file_for(state_dir, store_path))


def read_state_file(path: Path) -> dict[str, Any] | None:
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    if not isinstance(raw, dict) or any(key not in raw for key in _STATE_KEYS):
        return None
    if not isinstance(raw["pid"], int) or not isinstance(raw["port"], int):
        return None
    if not isinstance(raw["token"], str) or not raw["token"]:
        return None
    return raw


def write_state(state_dir: Path, state: dict[str, Any]) -> Path:
    """Write the state file for `state["store"]`, owner-only, atomically,
    in a state directory made or healed owner-only first
    (`_fsutil.ensure_owner_only_dir`)."""
    from ._fsutil import ensure_owner_only_dir, replace_atomic

    state_dir = Path(state_dir)
    ensure_owner_only_dir(state_dir, parents=True)
    path = state_file_for(state_dir, state["store"])
    tmp = path.with_name(path.name + f".{os.getpid()}.tmp")
    fd = os.open(str(tmp), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            json.dump(state, handle, sort_keys=True)
            handle.flush()
            os.fsync(handle.fileno())
    except BaseException:
        tmp.unlink(missing_ok=True)
        raise
    replace_atomic(tmp, path)
    return path


def remove_state(
    state_dir: Path, store_path: Path | str, *, pid: int | None = None
) -> None:
    """Remove the state file; with `pid`, only when the file names that pid."""
    path = state_file_for(state_dir, store_path)
    if pid is not None:
        current = read_state_file(path)
        if current is not None and current["pid"] != pid:
            return
    path.unlink(missing_ok=True)


# ---------------------------------------------------------------------------
# The store's locks
# ---------------------------------------------------------------------------


def lock_file_for(state_dir: Path, store_path: Path | str) -> Path:
    """The lock a daemon holds for its whole life while it serves
    `store_path`, beside its state file. The file is never removed: a
    process that unlinked it could let two lockers hold two inodes."""
    return state_file_for(state_dir, store_path).with_suffix(".lock")


def spawn_lock_file_for(state_dir: Path, store_path: Path | str) -> Path:
    """The lock a client holds while it starts a daemon for `store_path`
    and waits for it, so concurrent clients spawn one daemon, not one each."""
    return state_file_for(state_dir, store_path).with_suffix(".spawn.lock")


def try_lock(path: Path) -> Any | None:
    """An exclusive, non-blocking advisory lock on `path`: the open file
    that holds it, or None when another process (or another open of the
    file in this one) holds it. `flock` on POSIX, `msvcrt.locking` on one
    byte on Windows; either way the OS drops the lock with the process, so
    a lock never outlives its holder and needs no stale-lock handling.
    `release_lock` gives it back early."""
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    handle = open(path, "a+b")  # noqa: SIM115 - held for the lock's life
    try:
        if sys.platform == "win32":
            import msvcrt

            handle.seek(0)
            msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        handle.close()
        return None
    return handle


def acquire_lock(path: Path, *, wait: float) -> Any | None:
    """`try_lock`, retried for up to `wait` seconds: the held lock, or None
    when another process still holds it then."""
    deadline = time.monotonic() + wait
    while True:
        handle = try_lock(path)
        if handle is not None or time.monotonic() >= deadline:
            return handle
        time.sleep(_POLL_SECONDS)


def release_lock(handle: Any) -> None:
    """Give back a lock `try_lock` took."""
    try:
        if sys.platform == "win32":
            import msvcrt

            handle.seek(0)
            msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)
    except OSError:
        pass
    finally:
        handle.close()


@contextlib.contextmanager
def daemon_locks(
    state_dir: Path, store_files: Sequence[Path], *, command: str
) -> Iterator[str | None]:
    """Hold the spawn lock and the daemon lock (`spawn_lock_file_for`,
    `lock_file_for`) of each store file in ``store_files`` for the block,
    or yield why they could not be taken. The daemon lock is what a serving
    daemon holds for its whole life, so taking it proves none serves and
    keeps one from starting to; the spawn lock keeps a hook or the shim's
    first call from spawning one meanwhile, which would open the store
    before it found the lock taken.

    The one way a command that changes a store's file or its key ring
    under a daemon takes them: `backup restore` (`backup._daemon_locks`)
    and the `key` and `log accept-history` commands
    (`key_lifecycle.daemon_locks`). The reason names `bettermemory down`
    and ``command``, the command to run again."""
    from ._fsutil import ensure_owner_only_dir

    held: list[Any] = []
    seen: set[Path] = set()
    reason: str | None = None
    try:
        ensure_owner_only_dir(state_dir, parents=True)
        for store_file in store_files:
            for lock_path, what in (
                (spawn_lock_file_for(state_dir, store_file), "is starting"),
                (lock_file_for(state_dir, store_file), "serves"),
            ):
                if lock_path in seen:
                    continue
                seen.add(lock_path)
                handle = try_lock(lock_path)
                if handle is None:
                    reason = (
                        f"a bettermemory daemon {what} {store_file} (it holds "
                        f"{lock_path}); close every session using bettermemory "
                        "(Claude Code, Codex, ...), run `bettermemory down`, then "
                        f"run `bettermemory {command}` again"
                    )
                    break
                held.append(handle)
            if reason is not None:
                break
    except OSError as exc:
        reason = f"the daemon locks under {state_dir} cannot be taken: {exc}"
    try:
        yield reason
    finally:
        for handle in reversed(held):
            release_lock(handle)


# ---------------------------------------------------------------------------
# Processes and the wire
# ---------------------------------------------------------------------------


def pid_alive(pid: int) -> bool:
    """Whether a process with `pid` exists (not whether it is a daemon)."""
    if pid <= 0:
        return False
    if sys.platform == "win32":
        import ctypes

        kernel32 = ctypes.windll.kernel32
        process_query_limited_information = 0x1000
        still_active = 259
        handle = kernel32.OpenProcess(process_query_limited_information, False, pid)
        if not handle:
            return False
        try:
            code = ctypes.c_ulong()
            if not kernel32.GetExitCodeProcess(handle, ctypes.byref(code)):
                return False
            return code.value == still_active
        finally:
            kernel32.CloseHandle(handle)
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def health(
    port: int, *, timeout: float = 1.0, nonce: str | None = None
) -> dict[str, Any] | None:
    """GET /health on the daemon at `port`, or None when nothing answers.
    With `nonce`, the request asks the daemon to prove it holds its token
    (`health_proof`); whatever answers decides whether a ``proof`` comes
    back, so the reply says nothing about who answered until `proves`
    has read it.

    A listener that does not speak HTTP answers nothing either: its reply
    fails as `http.client.HTTPException` (a status line that is not one, a
    header line past the limit), which is neither an OSError nor a
    ValueError, and escaped this before 9.0.0rc12. A client that met one on
    a crashed daemon's port then raised where it should start a daemon
    beside it (`ensure_daemon`), and every hook failed while the listener
    stayed."""
    query = f"?{HEALTH_NONCE_PARAM}={nonce}" if nonce else ""
    try:
        with _LOOPBACK.open(
            f"http://{HOST}:{port}{HEALTH_PATH}{query}", timeout=timeout
        ) as response:
            body = json.loads(response.read().decode("utf-8"))
    except (OSError, ValueError, urllib.error.URLError, http.client.HTTPException):
        return None
    return body if isinstance(body, dict) and body.get("status") == "ok" else None


def valid_nonce(nonce: object) -> TypeGuard[str]:
    """Whether `nonce` is one ``/health`` answers a proof for: 32 to 128
    hex digits."""
    return isinstance(nonce, str) and _NONCE.fullmatch(nonce) is not None


def health_proof(token: str, nonce: str) -> str:
    """The proof a daemon holding `token` answers ``/health?nonce=`` with:
    hex(HMAC-SHA256(token, ``bettermemory-health-v1:`` + nonce)), the nonce
    as the ASCII text it was sent as. The daemon computes it
    (`daemon.build_app`), and a client that recomputes it from the state
    file's token knows it reached the daemon that wrote the file. One
    definition, so the two sides cannot drift.

    The token is encoded with ``surrogatepass``: a daemon's own token is
    ASCII, but the client reads it off a state file, where JSON can spell
    a lone surrogate that plain UTF-8 refuses to encode. Such a token then
    yields a proof no daemon answers with, and the reply reads as not
    ours (`proves`), rather than ending the hook in UnicodeEncodeError."""
    return hmac.new(
        token.encode("utf-8", errors="surrogatepass"),
        _PROOF_CONTEXT + nonce.encode("ascii"),
        hashlib.sha256,
    ).hexdigest()


def proves(state: Mapping[str, Any], answer: Mapping[str, Any], nonce: str) -> bool:
    """Whether `answer`, the ``/health`` reply to `nonce`, comes from the
    daemon `state` names.

    The reply is decided by its ``proof`` alone: the token's MAC over the
    nonce, compared in constant time, which only the process holding the
    state file's token can produce. Of `state` only the token is read. A
    reply without a proof is never ours, whatever pid and store it
    reports: ``/health`` answers both to any process on the host, so a
    listener another account left on a crashed daemon's port can repeat
    them. Before 9.0.0rc14 such a reply was taken for a daemon from before
    the proof (rc1 to rc11) when it repeated the pid and the store of a
    state file without `PROOF_STATE_KEY`. A daemon that old now reads as
    another listener: nothing is posted to it, its pid is not signalled,
    and `down` leaves it running and names its pid."""
    proof = answer.get("proof")
    if not isinstance(proof, str):
        return False
    expected = health_proof(str(state["token"]), nonce)
    # Bytes, not str: compare_digest refuses a str that is not ASCII, and
    # the proof is whatever the listener chose to send.
    return hmac.compare_digest(
        proof.encode("utf-8", errors="replace"), expected.encode("ascii")
    )


class Identified(NamedTuple):
    """What answered ``/health`` at a state file's port: `answer`, its reply
    (None when nothing answered), and `ours`, whether that reply proved it
    the daemon the state file names (`proves`)."""

    answer: dict[str, Any] | None
    ours: bool

    @property
    def foreign(self) -> bool:
        """Something answers at the port, and it is not our daemon."""
        return self.answer is not None and not self.ours


def identify(state: Mapping[str, Any], *, timeout: float = 0.5) -> Identified:
    """GET ``/health`` at the port `state` names with a fresh nonce
    (`secrets.token_hex(16)`), and whether what answers is the daemon that
    wrote `state`. One request, the one a client's discovery made before
    the proof existed. Its connection carries nothing else: the token goes
    out only on a connection `post` proves for itself
    (`_proven_connection`)."""
    nonce = secrets.token_hex(16)
    answer = health(int(state["port"]), timeout=timeout, nonce=nonce)
    if answer is None:
        return Identified(None, False)
    return Identified(answer, proves(state, answer, nonce))


def _warn_unreplaceable(state: Mapping[str, Any]) -> None:
    """One warning that the store is held by a process this client can
    neither use nor replace: what answers at `state`'s port does not prove
    itself the daemon the state file names, and the state file's pid holds
    the store's lock, so no daemon of this version can start while it runs
    (`ensure_daemon`). The line names the remedy: a daemon from before
    9.0.0rc12 (a state file without `PROOF_STATE_KEY`) is stopped by its
    pid, or replaced by `bettermemory service install` where a service
    runs it. Nothing the listener sent is quoted. `logging` is imported
    here, as in `_warn_foreign`."""
    import logging

    pid = state["pid"]
    what = (
        "a bettermemory daemon from before 9.0.0rc12, which offers no proof"
        if PROOF_STATE_KEY not in state
        else "a process that does not prove itself the daemon its state file names"
    )
    logging.getLogger(__name__).warning(
        "the store %s is held by pid %s, and what answers at %s:%s is %s: "
        "nothing is sent to it, and no daemon of this version can start while "
        "it runs. Stop pid %s (`kill %s`, or `taskkill /PID %s` on Windows), "
        "or run `bettermemory service install` if a service runs it; the next "
        "call starts this version's daemon",
        state["store"],
        pid,
        HOST,
        state["port"],
        what,
        pid,
        pid,
        pid,
    )


def _warn_foreign(state: Mapping[str, Any]) -> None:
    """One warning that the listener at `state`'s port is not the daemon
    the state file names. `logging` is imported here, as in `_keeps`: only
    this case pays for it. On the hook path, which configures no logging,
    the last-resort handler prints the line on stderr, beside the hook's
    own failure lines. Nothing the listener sent is quoted: the line names
    only what the state file holds."""
    import logging

    logging.getLogger(__name__).warning(
        "the process answering at %s:%s is not the bettermemory daemon its "
        "state file names (pid %s, store %s): nothing is sent to it",
        HOST,
        state["port"],
        state["pid"],
        state["store"],
    )


def _warn_still_stopping(state: Mapping[str, Any], theirs: object) -> None:
    """One warning that an older daemon was asked to stop and is still
    finishing what it had in flight, so this client goes on without one.
    `logging` is imported here, as in `_warn_foreign`."""
    import logging

    logging.getLogger(__name__).warning(
        "the daemon of version %s (pid %s) was asked to stop for a newer one "
        "and is still finishing its work: a client after this one starts the "
        "new daemon",
        theirs,
        state["pid"],
    )


class NotProven(urllib.error.URLError):
    """The listener at a daemon's port did not prove, on the connection
    `post` opened to it, that it holds the token (`_proven_connection`).
    Only the proof's ``/health`` request went to it: no token, no payload.
    `port` is the port, `why` what the listener did instead."""

    def __init__(self, port: int, why: str) -> None:
        super().__init__(
            f"the listener at {HOST}:{port} did not prove it holds the "
            f"daemon's token ({why}); nothing was sent to it"
        )
        self.port = port
        self.why = why


def proof_failure(
    status: int, closes: bool, raw: bytes, token: str, nonce: str
) -> str | None:
    """Why a ``/health`` reply, asked with `nonce` on a connection that is
    to carry `token` next, does not prove that connection's listener holds
    `token`; None when it does. The one judgement of a connection's proof,
    for a hook's post (`_proven_connection`, over `http.client`) and for
    each connection the shim's pool opens (`shim._prove`, over `h11`):
    HTTP 200, at most `PROOF_REPLY_CAP` bytes (`raw` read to one byte
    past it), a reply that leaves the connection open (`closes` false: a
    ``Connection: close`` or HTTP/1.0 reply cannot carry the request
    after it), a JSON object with ``"status": "ok"``, and its proof of
    `token` (`proves`). The reasons name only what the reply lacked;
    nothing the listener sent is quoted."""
    if status != 200:
        return f"HTTP {status}"
    if len(raw) > PROOF_REPLY_CAP:
        return "a reply longer than a daemon's /health"
    if closes:
        return "a reply that closes the connection"
    try:
        answer = json.loads(raw.decode("utf-8"))
    except ValueError:
        return "a reply that is not JSON"
    if not isinstance(answer, dict) or answer.get("status") != "ok":
        return "a reply that is not a daemon's /health"
    if not proves({"token": token}, answer, nonce):
        return "a wrong proof" if "proof" in answer else "no proof of the token"
    return None


def _proven_connection(
    port: int, token: str, *, timeout: float
) -> http.client.HTTPConnection:
    """A connection to `port` whose listener has just proven on it that it
    holds `token`: ``GET /health`` with a fresh nonce, the reply's proof
    checked (`proves`), and the connection kept open for the request that
    carries the token. Before 9.0.0rc14 the token went down a connection of
    its own, opened after the proof `identify` had asked for on another,
    so a daemon that crashed in between and a listener that took its port
    received the token; a long-running shim met that moment on every call
    after a crash. Proven here, on the connection that then carries the
    token, nothing can stand between the proof and the token: a TCP
    connection cannot change peers, and a daemon that dies drops it.

    The connection is HTTP/1.1 keep-alive, as uvicorn serves it. A reply
    that closes it (``Connection: close``, an HTTP/1.0 server) cannot
    carry the request after it, and `auto_open` is turned off so that
    `http.client` never opens another, unproven one in its place.

    Raises `NotProven` when the listener answers anything but a proof of
    `token` (no proof, a wrong one, a reply that is not HTTP, a reply that
    closes the connection), and `urllib.error.URLError` around the
    `OSError` when nothing answers (refused, reset, timed out)."""
    nonce = secrets.token_hex(16)
    connection = http.client.HTTPConnection(HOST, port, timeout=timeout)
    try:
        connection.request(
            "GET",
            f"{HEALTH_PATH}?{HEALTH_NONCE_PARAM}={nonce}",
            headers={"Accept": "application/json"},
        )
        response = connection.getresponse()
        raw = response.read(PROOF_REPLY_CAP + 1)
        status, closes = response.status, response.will_close
    except OSError as exc:
        connection.close()
        raise urllib.error.URLError(exc) from exc
    except http.client.HTTPException as exc:
        connection.close()
        raise NotProven(
            port, f"a reply that is not HTTP: {type(exc).__name__}"
        ) from exc
    why = proof_failure(status, closes or connection.sock is None, raw, token, nonce)
    if why is not None:
        connection.close()
        raise NotProven(port, why)
    connection.auto_open = 0
    return connection


def post(
    port: int, token: str, path: str, payload: dict[str, Any], *, timeout: float
) -> dict[str, Any]:
    """POST `payload` as JSON with the bearer token; the reply as a dict.

    The request goes down a connection whose listener has just proven on
    it that it holds `token` (`_proven_connection`), so every call pays one
    ``/health`` round trip on an open loopback connection before its
    request, and a listener that is not the daemon gets neither the token
    nor `payload`, whenever it took the port. Each call opens, proves and
    closes its own connection: after any failure the next call proves
    again before it sends the token.

    Raises `urllib.error.URLError` (or `HTTPError`) on any failure:
    `NotProven`, a `URLError`, when the listener does not prove itself;
    `HTTPError` for a reply that is not 2xx; `URLError` around the
    `OSError` or `http.client.HTTPException` that ended the exchange."""
    connection = _proven_connection(port, token, timeout=timeout)
    try:
        connection.request(
            "POST",
            path,
            body=json.dumps(payload).encode("utf-8"),
            headers={
                "Content-Type": "application/json",
                "Authorization": f"Bearer {token}",
            },
        )
        response = connection.getresponse()
        raw = response.read()
    except (OSError, http.client.HTTPException) as exc:
        raise urllib.error.URLError(exc) from exc
    finally:
        connection.close()
    if not 200 <= response.status < 300:
        raise urllib.error.HTTPError(
            f"http://{HOST}:{port}{path}",
            response.status,
            response.reason,
            response.headers,
            io.BytesIO(raw),
        )
    body = json.loads(raw.decode("utf-8"))
    return body if isinstance(body, dict) else {}


class Started(NamedTuple):
    """A daemon process this client spawned: the child, the log file its
    output goes to, and the size that log had before the child started, the
    offset at which the child's own lines begin."""

    child: subprocess.Popen[Any]
    log: Path
    log_offset: int


class DaemonExited(RuntimeError):
    """The daemon a client started exited before any daemon answered: a
    config that does not parse, a store that cannot be opened, anything
    that stops `bettermemory up --foreground` at start. `status` is its
    exit status, `error` the last line it wrote to its log (None when it
    wrote none), `log` that file."""

    def __init__(
        self, store_path: Path | str, status: int, error: str | None, log: Path
    ) -> None:
        self.status = status
        self.error = error
        self.log = log
        reason = f": {error}" if error else ""
        super().__init__(
            f"the daemon started for {store_path} exited with status {status} "
            f"before it answered{reason} (log {log})"
        )


# The most of a child's log read back for its last line.
_LOG_TAIL_BYTES = 1 << 16


def _last_log_line(started: Started) -> str | None:
    """The last non-empty line the child wrote to its log, None when it
    wrote none or the log cannot be read."""
    try:
        with open(started.log, "rb") as handle:
            size = os.fstat(handle.fileno()).st_size
            handle.seek(max(started.log_offset, size - _LOG_TAIL_BYTES))
            tail = handle.read()
    except OSError:
        return None
    for line in reversed(tail.decode("utf-8", errors="replace").splitlines()):
        if line.strip():
            return line.strip()[:500]
    return None


def start_daemon(
    state_dir: Path,
    store_path: Path | str,
    *,
    port: int | None = None,
    env: dict[str, str] | None = None,
) -> int:
    """Spawn `bettermemory up --foreground` detached from this process and
    return the pid of the process spawned. That need not be the daemon's: a
    Windows venv's python.exe is a launcher that runs the interpreter as its
    child and waits for it, and the daemon writes its own pid to the state
    file, which is the one to act on. The child inherits `env` (default:
    this environment) with the state directory pinned, so it writes the
    state file where the caller will look for it, and the store's
    directory pinned when `env` names none, so it serves `store_path`."""
    return _spawn(state_dir, store_path, port=port, env=env).child.pid


def daemon_process_env(
    env: Mapping[str, str], *, state_dir: Path, store_path: Path | str
) -> dict[str, str]:
    """A copy of `env` for a daemon process that runs in `state_dir`.

    The store's directory is set to the store's parent when `env` names
    none, or names it empty, which the resolution rule reads as none, so
    a daemon never resolves a store of its own where it runs.
    Each of `_PATH_ENVS` that is set is made absolute against this
    process's directory, which is what a relative value meant:
    `Config.resolved_directory` reads the store directory on every call,
    so a relative value left in place would resolve against the state
    directory once the process has moved there. The state directory is
    set to `state_dir`, resolved.

    The variables that name one repository to git (`_git.SCRUBBED_ENV`:
    ``GIT_DIR``, ``GIT_WORK_TREE`` and the rest) are dropped. Git exports
    them to a hook of a linked worktree, and a session hook that ran
    there may be what starts the daemon: `location` would read every
    later caller's folder as that one repository, and file what they
    save under its project.

    The keys directory is resolved but for its last component
    (`_pin_keys_dir`): a keys directory that is a symbolic link reaches
    the daemon as the link. Resolved through, a link to a volume that is
    not mounted named the directory it points at, where the daemon found
    no key, wrote a new one and rekeyed the store, the very failure the
    owner's opener refuses for a link it can see (`log.KeyRing.load_current`
    reads it as a key it cannot read, and the daemon exits saying so)."""
    from ._git import SCRUBBED_ENV

    pinned = {name: value for name, value in env.items() if name not in SCRUBBED_ENV}
    if not pinned.get(_STORE_DIR_ENV):
        pinned[_STORE_DIR_ENV] = str(Path(store_path).parent)
    for name in _PATH_ENVS:
        value = pinned.get(name)
        if value and name == _KEYS_DIR_ENV:
            pinned[name] = _pin_keys_dir(value)
        elif value:
            pinned[name] = str(Path(value).expanduser().resolve())
    pinned[STATE_DIR_ENV] = str(Path(state_dir).expanduser().resolve())
    return pinned


def _pin_keys_dir(value: str) -> str:
    """`value`, the keys directory, absolute with every component but the
    last resolved, so the directory itself, when it is a symbolic link,
    stays one (`daemon_process_env`). A value whose last component names
    no directory entry (``.``, ``..``, a root) is resolved whole."""
    path = Path(value).expanduser().absolute()
    if path.name in ("", ".", ".."):
        return str(path.resolve())
    return str(path.parent.resolve() / path.name)


def enter_state_dir(state_dir: Path, store_path: Path | str) -> Path:
    """Move this process into `state_dir` as a daemon, and return it resolved.

    A daemon started by hand (`up --foreground`, or a supervisor that sets
    no working directory) would otherwise keep the directory it was
    started from, and Windows holds a process's working directory open
    against a rename or a delete for the process's life. The path
    variables are pinned in this environment first (`daemon_process_env`),
    since they must be made absolute before the process moves, and the
    names it drops are removed here too. A spawned
    daemon arrives here already pinned and already in its state directory,
    so for it nothing changes. The directory is made or healed owner-only
    (`_fsutil.ensure_owner_only_dir`) before the daemon opens its lock in
    it, as `_spawn` does before it opens the log."""
    from ._fsutil import ensure_owner_only_dir

    state_dir = Path(state_dir).expanduser().resolve()
    ensure_owner_only_dir(state_dir, parents=True)
    pinned = daemon_process_env(os.environ, state_dir=state_dir, store_path=store_path)
    for name in [name for name in os.environ if name not in pinned]:
        del os.environ[name]
    os.environ.update(pinned)
    os.chdir(state_dir)
    return state_dir


def _spawn(
    state_dir: Path,
    store_path: Path | str,
    *,
    port: int | None,
    env: dict[str, str] | None,
) -> Started:
    """`start_daemon`, returning the child itself and where its log begins.

    The child runs in the state directory, not where this process stands.
    Windows holds a process's working directory open, so a daemon spawned
    from a project checkout pinned that checkout against a rename or a
    delete until `down`; the state directory is held by the child's log
    and lock handles anyway. Nothing the daemon reads once it serves
    depends on its working directory (each hook posts its caller's cwd,
    the shim sends its own), but the path variables it resolves at
    startup (`_PATH_ENVS`, the state directory) would resolve a relative
    value against it, so they are made absolute first
    (`daemon_process_env`), against this process's directory, which is
    what a relative value meant. The
    store's directory is pinned the same way when `env` names none
    (`daemon_env_for` does), since a daemon left to resolve its store
    where it runs would open one under the state directory.

    The state directory is made or healed owner-only first
    (`_fsutil.ensure_owner_only_dir`, every ancestor it creates too), and
    the log is opened owner-only (`_open_log`): the daemon tightened the
    directory only when it wrote its state file, so a daemon that exited
    before that left a directory and a log, which holds the store's path
    and every start's errors, at the umask, typically readable by every
    account on the host."""
    from ._fsutil import ensure_owner_only_dir

    state_dir = Path(state_dir).expanduser().resolve()
    ensure_owner_only_dir(state_dir, parents=True)
    child_env = daemon_process_env(
        os.environ if env is None else env, state_dir=state_dir, store_path=store_path
    )
    command = [sys.executable, "-m", "bettermemory", "up", "--foreground"]
    if port is not None:
        command += ["--port", str(port)]
    log_path = log_file_for(state_dir, store_path)
    log_handle = _open_log(log_path)
    try:
        offset = os.fstat(log_handle.fileno()).st_size
        kwargs: dict[str, Any] = {
            "stdin": subprocess.DEVNULL,
            "stdout": log_handle,
            "stderr": subprocess.STDOUT,
            "env": child_env,
            "cwd": str(state_dir),
            "close_fds": True,
        }
        if sys.platform == "win32":
            kwargs["creationflags"] = (
                subprocess.CREATE_NEW_PROCESS_GROUP | subprocess.DETACHED_PROCESS
            )
        else:
            kwargs["start_new_session"] = True
        child = subprocess.Popen(command, **kwargs)
    finally:
        log_handle.close()
    return Started(child=child, log=log_path, log_offset=offset)


def _open_log(path: Path) -> Any:
    """The daemon's log at `path`, opened for append and owner-only: made
    with mode 0o600, and an existing log this account owns that still
    carries group or other bits (one an earlier release made at the umask)
    is narrowed to 0o600 through the open descriptor. A log another
    account owns is left as it is; its owner chose its mode. POSIX modes
    mean nothing on Windows, where only the open is done."""
    flags = os.O_WRONLY | os.O_CREAT | os.O_APPEND | getattr(os, "O_BINARY", 0)
    fd = os.open(str(path), flags, 0o600)
    if sys.platform != "win32":
        try:
            found = os.fstat(fd)
            if found.st_uid == os.getuid() and found.st_mode & 0o077:
                os.fchmod(fd, 0o600)
        except OSError:
            pass
    return os.fdopen(fd, "ab")


def _answering(state_dir: Path, store_path: Path | str) -> dict[str, Any] | None:
    """The state of a daemon for `store_path` that answers /health and
    proves itself the daemon its state file names (`identify`); None when
    nothing answers there, or something else does. The daemon found is
    one this process uses (`_session_version`), which tells a shim that
    found its daemon again at another version to restart its client."""
    state = read_state(state_dir, store_path)
    if state is not None and identify(state, timeout=0.5).ours:
        _session_version(state)
        return state
    return None


#: For each store, as its daemon's state file names it, the version of the
#: first daemon this process used, and the versions found there since that
#: this process has told a restart for (`_session_version`).
_SESSION_VERSIONS: dict[str, str] = {}
_RESTART_TOLD: set[tuple[str, str]] = set()


def _session_version(state: Mapping[str, Any]) -> None:
    """Note the daemon in `state` as one this process uses. The first for
    a store is the daemon a long-lived client's session began with: the
    shim's ``initialize`` carried that daemon's instructions, and the MCP
    client loaded that daemon's ``tools/list`` and keeps it for the
    session. A daemon of another version found later for the store (the
    shim finds its daemon again through `_answering` after a restart)
    serves the session's calls under that daemon's tools, so the first
    time each other version is found one warning asks for a restart of
    the MCP client, which begins a session on the daemon's own tools. A
    hook and a CLI command find their daemon once per process and do not
    reach the warning. `logging` is imported only for it, as in `_keeps`."""
    store = state.get("store")
    if not isinstance(store, str) or not store:
        return
    seen = str(state.get("version"))
    began = _SESSION_VERSIONS.setdefault(store, seen)
    if began == seen or (store, seen) in _RESTART_TOLD:
        return
    _RESTART_TOLD.add((store, seen))
    import logging

    logging.getLogger(__name__).warning(
        "the daemon at %s:%s (pid %s) runs version %s, and this session began "
        "with the daemon of version %s, whose tools and instructions the MCP "
        "client still holds: restart the MCP client to load version %s's",
        HOST,
        state["port"],
        state["pid"],
        seen,
        began,
        seen,
    )


def wait_for_daemon(
    state_dir: Path,
    store_path: Path | str,
    *,
    timeout: float,
    started: Started | None = None,
) -> dict[str, Any] | None:
    """Poll the state file and /health until a daemon answers or `timeout`.

    With `started`, the child this client spawned is watched too: once it
    has exited and still no daemon answers (another client's daemon may
    have come up meanwhile, and is then the answer), the wait ends at once
    with `DaemonExited`, which carries the child's exit status and the
    last line of its log, instead of running out the timeout. A child that
    exited with `DAEMON_HELD_STATUS` found the store already served by a
    daemon that holds its lock, one still starting or busy, so the wait
    goes on for that daemon to answer."""
    deadline = time.monotonic() + timeout
    while True:
        state = _answering(state_dir, store_path)
        if state is not None:
            return state
        if started is not None and started.child.poll() is not None:
            state = _answering(state_dir, store_path)
            if state is not None:
                return state
            if started.child.returncode == DAEMON_HELD_STATUS:
                started = None
                continue
            raise DaemonExited(
                store_path,
                started.child.returncode,
                _last_log_line(started),
                started.log,
            )
        if time.monotonic() >= deadline:
            return None
        time.sleep(_POLL_SECONDS)


def start_and_wait(
    state_dir: Path,
    store_path: Path | str,
    *,
    port: int | None,
    env: dict[str, str] | None,
    timeout: float,
) -> dict[str, Any] | None:
    """Start a daemon for `store_path` and wait up to `timeout` for one to
    answer (`wait_for_daemon`), unless another process holds the store's
    lock (`lock_file_for`): then start none, and wait for that process.

    A held lock means a daemon of this store is alive: one still starting
    (it takes the lock before it writes its state file or listens), one
    busy past the health probe's half second, or one whose state file is
    gone. A daemon started beside it could not serve: it waits
    `LOCK_WAIT_SECONDS` for the lock and exits with `DAEMON_HELD_STATUS`,
    a process and a log line spent on every hook while the holder is slow.
    So while the lock is held this polls for a daemon that answers and
    proves itself (`_answering`, the check every discovery makes) and
    returns its state; when the lock comes free first (the holder exited
    without answering), it starts a daemon, within what is left of
    `timeout`; and when `timeout` passes first, it answers None, as a
    start nobody answered does. The lock is probed, never held
    (`_held_elsewhere`), so a daemon starting meanwhile is not kept from
    it. With the lock free this is the start it always was.

    Raises `OSError` when the spawn fails and `DaemonExited` as
    `wait_for_daemon` does."""
    deadline = time.monotonic() + timeout
    lock_path = lock_file_for(state_dir, store_path)
    while _held_elsewhere(lock_path):
        state = _answering(state_dir, store_path)
        if state is not None:
            return state
        if time.monotonic() >= deadline:
            return None
        time.sleep(_POLL_SECONDS)
    started = _spawn(state_dir, store_path, port=port, env=env)
    return wait_for_daemon(
        state_dir,
        store_path,
        timeout=max(deadline - time.monotonic(), _POLL_SECONDS),
        started=started,
    )


def _held_elsewhere(lock_path: Path) -> bool:
    """Whether the store's lock at `lock_path` is held at this instant by
    another process (or another open of it in this one). Probed as
    `_lock_free` probes it, taken and given back at once; a lock file that
    does not exist is free without being made, since a daemon creates it
    before it can hold it and nothing removes it. A lock this process
    cannot open reads as free, so the start goes ahead as it did before
    the probe."""
    if not os.path.exists(lock_path):
        return False
    return not _lock_free(lock_path)


def held_lock_reason(
    state_dir: Path, store_path: Path | str, *, timeout: float
) -> str | None:
    """Why no daemon answered within `timeout`, when the reason is a
    process holding the store's lock (`lock_file_for`); None when the
    lock is free at this instant (or cannot be opened, as `_held_elsewhere`
    reads it).

    For the callers of `ensure_daemon` and `start_and_wait` that got None
    and say why: the shim's reconnect and `bettermemory up`. A lock still
    held after the wait is a daemon that is starting, busy or hung, beside
    which `start_and_wait` starts none, so "no daemon could be started"
    alone would send the reader looking for a failed start that did not
    happen. Probed after the fact, taken and given back at once when it
    is free, never held: `ensure_daemon` keeps its return, and the hook's
    path, which does not ask why, pays nothing for it."""
    if not _held_elsewhere(lock_file_for(state_dir, store_path)):
        return None
    return (
        "a process holds the store's lock (a daemon starting, busy or hung) "
        f"and none answered within {timeout:g} s"
    )


def shutdown_daemon(
    state: dict[str, Any],
    *,
    state_dir: Path,
    timeout: float = SHUTDOWN_TIMEOUT_SECONDS,
    fall_back: bool = True,
) -> bool:
    """Ask the daemon in `state` to stop, then make sure it did. The
    shutdown endpoint is the mechanism; a signal is the fallback. Stopped
    means the store is released, not only the port closed (`_stopped`);
    `state_dir` is where the daemon's lock lives, the last thing it gives
    back.

    What answers at the state file's port must prove itself first
    (`identify`). Only a daemon that did is posted the shutdown, which
    carries the token, and only its port counts as the daemon's. A
    listener that is not ours gets nothing, and its port says nothing
    about our daemon, which is then stopped when its pid is gone or the
    store's lock is free.

    The signal goes to the state file's pid only when the daemon at the
    port proved itself, or when that pid is alive while the store's lock
    is held (`_holds_lock`): never on a state file alone. A daemon killed
    or crashed leaves its state file behind, and once the OS hands its pid
    to another process, a signal on the file's word alone would stop that
    process instead. With `fall_back` false none is sent, and `timeout`
    bounds the whole call, the proof and the post with it: a caller that
    waits less than the daemon may take to finish the requests in flight
    would cut them off."""
    end = time.monotonic() + timeout

    def within(bound: float) -> float:
        if fall_back:
            return bound
        return max(min(bound, end - time.monotonic()), _POLL_SECONDS)

    pid = int(state["pid"])
    port = int(state["port"])
    lock_path = lock_file_for(state_dir, state["store"])
    seen = pid_alive(pid)
    ours = identify(state, timeout=within(1.0)).ours
    watched = port if ours else None
    if ours:
        try:
            post(port, state["token"], SHUTDOWN_PATH, {}, timeout=within(2.0))
        except (OSError, ValueError, urllib.error.URLError):
            pass
    if not ours and not seen:
        # Nobody was asked to stop, and there is nobody here to signal: the
        # lock says at once whether the daemon runs.
        return _stopped(pid, watched, lock_path, seen=False)
    if _wait_stopped(pid, watched, lock_path, within(timeout), seen=seen):
        return True
    if not fall_back or not seen or (not ours and not _holds_lock(pid, lock_path)):
        return _stopped(pid, watched, lock_path, seen=seen)
    try:
        os.kill(pid, signal.SIGTERM)
    except OSError:
        return _stopped(pid, watched, lock_path)
    return _wait_stopped(pid, watched, lock_path, timeout)


def _holds_lock(pid: int, lock_path: Path) -> bool:
    """Whether `pid` may be taken for the process holding the store's lock:
    it is alive, and the lock is held. An advisory lock does not name its
    holder (`flock` and `msvcrt.locking` both keep that to the kernel), so
    this is the closest a client can read "the daemon still holds the
    lock": a daemon holds it from its start to its exit, and the OS drops
    it with the process, so a held lock means a daemon of this store is
    alive. The one case it misreads needs three things at once: the state
    file's daemon gone, its pid reused by another process of this account,
    and a new daemon of the same store holding the lock in the moment
    before it writes its own state file."""
    return pid_alive(pid) and not _lock_free(lock_path)


def _port_open(port: int) -> bool:
    try:
        with socket.create_connection((HOST, port), timeout=0.2):
            return True
    except OSError:
        return False


def _lock_free(path: Path) -> bool:
    """Whether nobody holds the lock at `path`: taken for an instant and
    given back when it is free. A lock this process cannot open (another
    user's state directory, a read-only one) reads as free, and the port
    is then the signal, as it was before the lock."""
    try:
        handle = try_lock(path)
    except OSError:
        return True
    if handle is None:
        return False
    release_lock(handle)
    return True


def _stopped(pid: int, port: int | None, lock_path: Path, *, seen: bool = True) -> bool:
    """A daemon is stopped when its process is gone, or when it holds
    neither its port nor the store's lock; with `port` None (what answers
    at the state file's port did not prove itself ours, `shutdown_daemon`),
    when its process is gone or the lock is free. The lock
    (`lock_file_for`) is the last thing a daemon gives back: `daemon.serve`
    closes the store and removes the state file before it, so a free lock
    means no handle of the daemon is open on the store's files, and the
    store can be moved, copied or removed the moment `down` returns, on
    Windows too, where an open handle refuses the rename. The port closes
    earlier, as the server stops accepting and while the store is still
    open, so it is the signal only for a daemon that holds no lock: one
    from before the lock, or a zombie a parent has not reaped, which still
    answers `os.kill(pid, 0)` but whose socket and lock the OS dropped
    with its handles.

    `seen` is whether the pid was alive when the stop began. One that never
    was may belong to a daemon outside this process's own pid namespace (a
    container or a sandbox that shares the state directory), which this
    process cannot tell from a dead one; there the lock alone decides,
    because it works across namespaces."""
    if not pid_alive(pid):
        return seen or _lock_free(lock_path)
    if port is not None and _port_open(port):
        return False
    return _lock_free(lock_path)


def _wait_stopped(
    pid: int,
    port: int | None,
    lock_path: Path,
    timeout: float,
    *,
    seen: bool = True,
) -> bool:
    deadline = time.monotonic() + timeout
    while not _stopped(pid, port, lock_path, seen=seen):
        if time.monotonic() >= deadline:
            return False
        time.sleep(_POLL_SECONDS)
    return True


_VERSION = re.compile(r"(\d+)\.(\d+)\.(\d+)(?:(a|b|rc)(\d+))?(?:\.dev(\d+))?")
_PRE_RANK = {"a": 0, "b": 1, "rc": 2}


def version_key(text: object) -> tuple[int, ...] | None:
    """`text` as a key that sorts in PEP 440 order for the shapes this
    project spells (`X.Y.Z`, `X.Y.ZrcN`, `X.Y.Z.devN`; `aN` and `bN` read
    the same way): a dev release before the pre-releases of its version,
    those before the final. None for anything else, a version this cannot
    place. `re` is the one module this costs, and `urllib.request` imports
    it already, so the hook path pays nothing for it."""
    if not isinstance(text, str):
        return None
    match = _VERSION.fullmatch(text.strip())
    if match is None:
        return None
    major, minor, patch, pre, pre_n, dev = match.groups()
    if pre is not None:
        pre_key = (_PRE_RANK[pre], int(pre_n))
    elif dev is not None:
        pre_key = (-1, 0)
    else:
        pre_key = (3, 0)
    dev_key = (0, int(dev)) if dev is not None else (1, 0)
    return (int(major), int(minor), int(patch), *pre_key, *dev_key)


def _keeps(state: dict[str, Any], theirs: object, mine: str) -> bool:
    """Whether a client of version `mine` keeps the daemon in `state`,
    which reports version `theirs`: yes for the same version and for a
    newer one, with one log line for the newer; no for an older one and
    for one whose version `version_key` cannot read, which the caller
    then replaces. A newer daemon is kept and used because two installs
    at different versions on one store (the plugin's `uvx bettermemory==X`
    beside a `uv tool install` or a venv) would otherwise
    restart the daemon under each other, each flip costing the other
    client a failed call and the shutdown wait. `logging` is imported
    here, not at the top: only a kept newer daemon pays for it, and the
    hook path, which configures no logging, drops the line (INFO is
    under the last-resort handler's level) while the shim's stderr shows
    it once at start. A daemon kept is one this process uses
    (`_session_version`)."""
    if theirs == mine:
        _session_version(state)
        return True
    ours, other = version_key(mine), version_key(theirs)
    if ours is None or other is None or other < ours:
        return False
    _session_version(state)
    import logging

    logging.getLogger(__name__).info(
        "keeping the daemon of version %s at %s:%s (pid %s), newer than this "
        "client's %s",
        theirs,
        HOST,
        state["port"],
        state["pid"],
        mine,
    )
    return True


def ensure_daemon(
    state_dir: Path,
    store_path: Path | str,
    *,
    version: str,
    start: bool = True,
    port: int | None = None,
    timeout: float = START_TIMEOUT_SECONDS,
    wait_out_stop: bool = False,
    env: dict[str, str] | None = None,
) -> dict[str, Any] | None:
    """The state of a running daemon for `store_path` that a client of
    `version` can use, starting one when `start` and none answers. A
    daemon of an older version, or of one `version_key` cannot read, is
    stopped and replaced; one of the same or a newer version is kept
    (`_keeps`). None when no daemon can be reached, or none answers within
    `timeout`. Raises `DaemonExited` when the daemon it started exited
    before any answered, naming that daemon's error.

    `timeout` covers the stop of the older daemon too. An idle one stops in
    milliseconds, but one with requests in flight may take
    `SHUTDOWN_TIMEOUT_SECONDS`, and that wait came before the start's own:
    the shim then answered Claude Code after the 30 s it gives a server to
    connect, and a hook outlived its harness timeout. A stop that outlasts
    `timeout` is left to finish, no signal sent and the state file kept
    (`_warn_still_stopping`); the answer is None, and the first client after
    it has finished starts the new daemon. `wait_out_stop` is for `up`,
    which nothing bounds: it waits the stop out, and `timeout` is then the
    start's alone.

    A state file whose daemon does not answer is left for the daemon
    started next to overwrite, not removed: it may name a daemon that is
    still starting (the file is written before the port listens) or busy,
    and removing it would leave that daemon serving unseen. The daemon's
    own lock (`lock_file_for`) is what keeps a second one from serving the
    store; the client side only keeps concurrent clients from each
    spawning one: whoever takes the spawn lock spawns and waits, and the
    others wait for the lock or for a daemon to answer, whichever comes
    first. Whoever takes it spawns nothing while another process holds the
    store's lock: it waits, within `timeout`, for that holder to answer
    and prove itself, and starts a daemon only if the lock comes free
    first (`start_and_wait`).

    A daemon answers only when it proves itself the one the state file
    names (`identify`). Something else answering at that port, a listener
    on a crashed daemon's port or another store's daemon, is logged once
    and left alone: it is neither kept, nor asked to stop, nor signalled,
    and the daemon started next binds another port (`daemon.bind`) and
    rewrites the state file. When the state file's pid holds the store's
    lock as well (`_holds_lock`), as a daemon from before 9.0.0rc12 does
    while it runs, no daemon can start for the store until that process
    exits: nothing is started or waited for, one warning names the remedy
    (`_warn_unreplaceable`), and the answer is None at once, so a hook
    spends the proof's half second there, not the start's
    `START_TIMEOUT_SECONDS`. That default is the hooks' wait; `up` and the
    shim pass `SERVER_START_TIMEOUT_SECONDS`."""
    deadline = time.monotonic() + timeout
    state = read_state(state_dir, store_path)
    if state is not None:
        found = identify(state, timeout=0.5)
        if found.ours and found.answer is not None:
            if _keeps(state, found.answer.get("version"), version):
                return state
            if wait_out_stop:
                shutdown_daemon(state, state_dir=state_dir)
                deadline = time.monotonic() + timeout
            elif not shutdown_daemon(
                state,
                state_dir=state_dir,
                timeout=max(deadline - time.monotonic(), _POLL_SECONDS),
                fall_back=False,
            ):
                _warn_still_stopping(state, found.answer.get("version"))
                return None
            remove_state(state_dir, store_path, pid=int(state["pid"]))
        elif found.foreign:
            if _holds_lock(int(state["pid"]), lock_file_for(state_dir, store_path)):
                _warn_unreplaceable(state)
                return None
            _warn_foreign(state)
    if not start:
        return None
    spawn_lock = try_lock(spawn_lock_file_for(state_dir, store_path))
    while spawn_lock is None:
        state = _answering(state_dir, store_path)
        if state is not None:
            return state
        if time.monotonic() >= deadline:
            return None
        time.sleep(_POLL_SECONDS)
        spawn_lock = try_lock(spawn_lock_file_for(state_dir, store_path))
    try:
        # A client that held the lock before this one may have started a
        # daemon that answers by now.
        state = _answering(state_dir, store_path)
        if state is not None and _keeps(state, state.get("version"), version):
            return state
        # No daemon is started while the store's lock is held: the holder
        # is waited for instead (`start_and_wait`).
        try:
            return start_and_wait(
                state_dir,
                store_path,
                port=port,
                env=env,
                timeout=max(deadline - time.monotonic(), _POLL_SECONDS),
            )
        except OSError:
            return None
    finally:
        release_lock(spawn_lock)


def resolved_store_path() -> Path:
    """The store the CLI would open from here, by the config's own rule.

    BETTERMEMORY_DIR, when set and not empty, decides the directory before
    anything in the config file can (`Config.resolved_directory`), so it
    is read here directly, expanded and resolved as the config reads it,
    and no config is loaded: a hook run with it set imports neither the
    config module nor what it imports. The variable unset, the config is
    loaded and its rule decides.

    With the variable set, a malformed config stops no hook, no shim and no
    `bettermemory up`, `down` or `status` from reaching a running daemon. The
    default config file is not created here (a daemon a hook or `up` starts loads
    the config and creates it), and the config's notices, a store under a
    system directory or a key a release removed, are not logged here (that
    daemon logs them to its log file). A malformed config still stops a
    daemon from starting, so where none is running the daemon the hook or
    `up` starts exits at once, and they report its error from its log
    (`DaemonExited`)."""
    named = os.environ.get("BETTERMEMORY_DIR")
    if named:
        if named.startswith(("$", "%")):
            # Loaded only here: a hook imports as few modules as it can.
            from ._paths import refuse_a_variable

            refuse_a_variable("BETTERMEMORY_DIR", named)
        return Path(named).expanduser().resolve() / STORE_FILENAME
    from .config import load_config

    return load_config().resolved_directory() / STORE_FILENAME


#: `identity.ENV_HARNESS_SESSION`, spelled here because the hook path
#: imports neither pydantic nor anything that pulls it in
#: (`tests/test_hook_client.py`); a test pins the two equal.
HARNESS_SESSION_ENV = "CLAUDE_CODE_SESSION_ID"
#: Set by Claude Code in every hook's environment: "1" when a person is
#: attending the session, "0" for `claude -p` and SDK runs. The hook
#: forwards `attended` only for exactly "1" (`capture_hook`), so an older
#: host, another harness and a scripted run all read as unattended.
ATTENDED_ENV = "CLAUDE_CODE_SESSION_ATTENDED"


def daemon_env_for(store_path: Path | str) -> dict[str, str]:
    """The environment a daemon for `store_path` is started with: the
    store pinned, so the child resolves exactly the store the caller did,
    and the harness session id dropped: one daemon serves every
    conversation, and the id of the one that happened to start it names
    none of the others (each shim forwards its own as a header). The
    attended mark is dropped for the same reason: it describes the session
    whose hook started the daemon, and each hook forwards its own."""
    env = dict(os.environ)
    env[_STORE_DIR_ENV] = str(Path(store_path).parent)
    env.pop(HARNESS_SESSION_ENV, None)
    env.pop(ATTENDED_ENV, None)
    return env


def package_version() -> str:
    """This package's version, as `bettermemory.__version__` reads it: from
    the `_version.py` the build wrote, with no `importlib.metadata`, which
    is the fallback only where that file is absent. The daemon reports the
    same attribute (`daemon._version`), so a daemon this install started
    answers /health with the version this compares it against, and one an
    older install started does not and is replaced."""
    from . import __version__

    return __version__


# ---------------------------------------------------------------------------
# The hook commands
# ---------------------------------------------------------------------------


def _read_stdin_payload() -> dict[str, Any]:
    if sys.stdin is None or sys.stdin.isatty():
        return {}
    try:
        raw = sys.stdin.buffer.read(_STDIN_CAP_BYTES + 1)
    except (OSError, ValueError):
        return {}
    if len(raw) > _STDIN_CAP_BYTES:
        raise ValueError(f"the hook's input is over {_STDIN_CAP_BYTES >> 20} MB")
    try:
        payload = json.loads(raw.decode("utf-8", errors="replace") or "{}")
    except ValueError:
        return {}
    if not isinstance(payload, dict):
        return {}
    for name in ("prompt", "last_assistant_message"):
        text = payload.get(name)
        if not isinstance(text, str) or len(text) <= _POSTED_TEXT_CHARS:
            continue
        if name == "prompt":
            # Pastes make a prompt long, and cut in two one has no end: they
            # go whole, as the daemon would take them out.
            from .owner_prompt import probe_text

            text = probe_text(text, cut=False)
        if len(text) > _POSTED_TEXT_CHARS:
            half = _POSTED_TEXT_CHARS // 2
            text = f"{text[:half]}\n{text[-half:]}"
        payload[name] = text
    return payload


def _parse_hook_argv(argv: list[str]) -> tuple[str | None, dict[str, Any], bool]:
    """(event, flags, quiet) from the hook's argv, or event None on a
    usage error."""
    words = list(argv)
    if not words:
        return None, {}, False
    head = words.pop(0)
    event: str | None
    if head == "hook":
        if not words or words[0] not in HOOK_EVENTS:
            return None, {}, False
        event = words.pop(0)
    else:
        event = _ALIASES.get(head)
        if event is None:
            return None, {}, False
    flags: dict[str, Any] = {}
    quiet = False
    while words:
        word = words.pop(0)
        if word == "--quiet":
            quiet = True
        elif word == "--dry-run":
            flags["dry_run"] = True
        elif word in ("--transcript-path", "--session-id", "--prompt") and words:
            flags[word[2:].replace("-", "_")] = words.pop(0)
        elif word in ("-h", "--help"):
            return None, {}, False
        else:
            return None, {}, False
    return event, flags, quiet


def _location_probe(payload: dict[str, Any]) -> None:
    """Put the caller's namespace probe in the payload (design 8.1,
    `_location_probe.probe`, which `location` re-exports): the cwd
    resolved, its object and the host's name, which the daemon compares
    with its own reading of that path. The probe's module imports only the
    standard library, so a hook pays for no capture module here."""
    from ._location_probe import probe

    cwd = payload.get("cwd")
    if isinstance(cwd, str) and cwd:
        payload["location"] = probe(cwd)


def _membership_rounds(
    state: dict[str, Any], event: str, payload: dict[str, Any], reply: dict[str, Any]
) -> dict[str, Any]:
    """The client's half of the witness exchange (design 8.7): while the
    daemon's reply asks (``membership.ask``), the client captures its
    location in its own namespace (`location.capture`, writing the
    checkout token under the policy the daemon names, decision D11),
    opens its own machine (`machine.open_machine`) and answers each
    question about its repository from its own files (`location.answer`),
    and posts again; at most `location_git.EXCHANGE_ROUNDS` rounds. A
    re-mint question it answers finding another session's re-mint in
    place of the token replaced (`location_witness.remint_refused`) posts
    a fresh capture with the answers, so the round reads the file as it
    is (ENG-205). A final reply asking for a re-mint
    (``membership.remint``) re-mints the token of the checkout captured
    here (design 3.3), naming the token it replaces, where the file still
    holds that one (ENG-205). The daemon never reads the client's paths.

    A first reply that asks nothing returns at once, before `location` is
    imported: no round runs and nothing is captured, so no re-mint can
    follow either, and the common hook (the daemon read the cwd itself)
    loads none of the capture modules."""
    said = reply.get("membership")
    if not isinstance(said, dict) or not isinstance(said.get("ask"), dict):
        return reply
    from . import checkout_token, location, location_witness

    capture: location.Capture | None = None
    policy = False
    answers: dict[str, Any] = {}
    for _ in range(location.EXCHANGE_ROUNDS):
        said = reply.get("membership")
        question = said.get("ask") if isinstance(said, dict) else None
        if not isinstance(question, dict):
            break
        policy = bool(question.get("write_token"))
        cwd = payload.get("cwd")
        if not isinstance(cwd, str) or not cwd:
            break
        if capture is None or question.get("location") or question.get("machine"):
            from .machine import open_machine

            capture = location.capture(cwd, write_token=policy)
            payload["location"] = capture.to_token()
            payload["machine"] = location.identity_to_json(open_machine())
        else:
            answers = location.answer(question, answers, capture)
            payload["answers"] = answers
            if location_witness.remint_refused(question, answers):
                # Another session re-minted the checkout first and the
                # file holds its token: post what the file holds (ENG-205).
                capture = location.capture(cwd, write_token=policy, use_cache=False)
                payload["location"] = capture.to_token()
        reply = post(
            state["port"],
            state["token"],
            HOOK_PATH + event,
            payload,
            timeout=HOOK_TIMEOUT_SECONDS,
        )
    said = reply.get("membership")
    if (
        isinstance(said, dict)
        and said.get("remint")
        and capture is not None
        and capture.git_dir
    ):
        checkout_token.remint(
            capture.git_dir,
            policy=policy,
            bare=capture.kind == location.BARE,
            replacing=checkout_token.lineage(
                capture.token or capture.token_written, capture.object_key
            ),
        )
    return reply


def _failure(exc: Exception) -> str:
    """What a failed hook says on its one stderr line: the daemon's own
    account when its reply carries one (the hook body's error, as
    `events.StoreBusy` words a busy store), else the exception."""
    if isinstance(exc, urllib.error.HTTPError):
        try:
            body = json.loads(exc.read().decode("utf-8"))
        except (OSError, ValueError, AttributeError):
            body = None
        said = body.get("error") if isinstance(body, dict) else None
        if isinstance(said, str) and said:
            return said
    return f"{exc.__class__.__name__}: {exc}"


#: The command the daemon names when it refuses an 8.x directory
#: (`store_schema.refuse_unmigrated_v8`), and what a session is told of it.
_MIGRATE = "`bettermemory migrate v8`"
_NOT_IMPORTED = (
    "[bettermemory] No memory is available in this session: the memories "
    "bettermemory 8 kept are not imported into version 9 yet. Tell the user to "
    f"close the other sessions and run {_MIGRATE} in a terminal (with the Claude "
    "Code plugin: `uvx bettermemory@latest migrate v8`). Nothing is lost: the old "
    "files are left as they are."
)


def _write_block(text: str) -> None:
    """Write `text` to stdout as UTF-8, whatever encoding Python gave the
    stream: to a pipe on Windows that is the computer's code page, which has
    no arrow, no emoji and, by country, no accents, and one such character in
    one memory kept the whole block from being printed. The harness reads
    UTF-8. Half of a surrogate pair is written as its escape."""
    out = text if text.endswith("\n") else text + "\n"
    raw = getattr(sys.stdout, "buffer", None)
    if raw is None:
        sys.stdout.write(out)
    else:
        sys.stdout.flush()
        raw.write(out.encode("utf-8", "backslashreplace"))
    sys.stdout.flush()


def _blackhole_stdout() -> None:
    try:
        sys.stdout = open(os.devnull, "w", encoding="utf-8")  # noqa: SIM115
    except OSError:
        pass


#: The `tool_input` fields of a PreToolUse payload the rule check reads;
#: the rest (a Write's whole content, an Edit's strings) stays here.
_PRE_TOOL_INPUT_KEYS = ("file_path", "notebook_path", "command")


def _pre_tool_worth_posting(payload: dict[str, Any]) -> bool:
    """Whether a PreToolUse call would write a file the rule check reads
    the store for (`_rule_targets.checked_targets`, standard library
    only), or is an outside call the daemon notes for the outside-input
    label (`outside_input.is_outside_tool`). Almost every Write, Edit and
    Bash call is neither, and ends here without a daemon; one that is has
    its `tool_input` cut to the fields the daemon reads before it is
    posted."""
    from ._rule_targets import checked_targets
    from .outside_input import is_outside_tool

    if is_outside_tool(payload.get("tool_name"), payload.get("tool_input")):
        # An outside call (`outside_input`): the daemon notes its session,
        # and the only input it reads is a resource tool's server.
        tool_input = payload.get("tool_input")
        server = tool_input.get("server") if isinstance(tool_input, dict) else None
        payload["tool_input"] = {"server": server} if isinstance(server, str) else {}
        return True
    if not checked_targets(payload):
        return False
    tool_input = payload.get("tool_input")
    if isinstance(tool_input, dict):
        payload["tool_input"] = {
            k: v for k, v in tool_input.items() if k in _PRE_TOOL_INPUT_KEYS
        }
    return True


def hook_main(argv: list[str]) -> int:
    """`bettermemory hook <event>` and its three aliases. Always returns 0:
    a hook must never break the harness's turn; a failure is one stderr
    line and no stdout. A store whose open would refuse it
    (`_store_refusal.store_refusal`) ends the hook in that line before any
    daemon is started."""
    event, flags, quiet = _parse_hook_argv(argv)
    if event is None:
        print(
            "usage: bettermemory hook {session-start|stop|prompt|pre-tool} [--quiet] "
            "[--dry-run] "
            "[--transcript-path PATH] [--session-id ID] [--prompt TEXT]",
            file=sys.stderr,
        )
        return 0
    try:
        payload = _read_stdin_payload()
        payload.update(flags)
        with contextlib.suppress(OSError):  # this process's folder may be gone
            payload["cwd"] = payload.get("cwd") or os.getcwd()
        if event == "pre-tool" and not _pre_tool_worth_posting(payload):
            return 0
        _location_probe(payload)
        payload["quiet"] = quiet
        payload.pop("attended", None)
        if os.environ.get(ATTENDED_ENV) == "1":
            payload["attended"] = "1"
        store_path = resolved_store_path()
        from ._store_refusal import printable, store_refusal

        refusal = store_refusal(store_path)
        if refusal is not None:
            print(f"bettermemory hook {event}: {printable(refusal)}", file=sys.stderr)
            return 0
        state = ensure_daemon(
            resolve_state_dir(),
            store_path,
            version=package_version(),
            env=daemon_env_for(store_path),
        )
        if state is None:
            print(
                f"bettermemory hook {event}: no daemon could be reached or started",
                file=sys.stderr,
            )
            return 0
        reply = post(
            state["port"],
            state["token"],
            HOOK_PATH + event,
            payload,
            timeout=HOOK_TIMEOUT_SECONDS,
        )
        reply = _membership_rounds(state, event, payload, reply)
    except Exception as exc:  # noqa: BLE001 - the hook contract is exit 0
        print(f"bettermemory hook {event}: {_failure(exc)}", file=sys.stderr)
        said = getattr(exc, "error", None)
        if event == "session-start" and not quiet and _MIGRATE in str(said):
            # Stderr is shown to nobody when a hook ends with 0.
            print(_NOT_IMPORTED)
        return 0
    # A hook's JSON for the harness (the Stop's capture instruction) is
    # printed even under --quiet, and alone: Claude Code reads stdout as
    # one JSON object.
    out = reply.get("hook_output")
    if not (isinstance(out, str) and out):
        out = None if quiet else reply.get("stdout")
    if isinstance(out, str) and out:
        try:
            _write_block(out)
        except Exception as exc:  # noqa: BLE001
            print(
                f"bettermemory hook {event}: could not write the context block: "
                f"{exc.__class__.__name__}: {exc}",
                file=sys.stderr,
            )
            _blackhole_stdout()
    return 0


__all__ = [
    "DAEMON_HELD_STATUS",
    "DEFAULT_PORT",
    "DaemonExited",
    "HEALTH_NONCE_PARAM",
    "LOCK_WAIT_SECONDS",
    "NotProven",
    "HOOK_EVENTS",
    "HOOK_HARNESS_TIMEOUT_SECONDS",
    "HOOK_MARGIN_SECONDS",
    "HOOK_WORDS",
    "HOST",
    "Identified",
    "PROOF_REPLY_CAP",
    "PROOF_STATE_KEY",
    "STATE_DIR_ENV",
    "STORE_FILENAME",
    "Started",
    "acquire_lock",
    "canonical_store_path",
    "daemon_env_for",
    "daemon_locks",
    "daemon_process_env",
    "enter_state_dir",
    "ensure_daemon",
    "health",
    "health_proof",
    "held_lock_reason",
    "hook_budget_seconds",
    "hook_main",
    "identify",
    "lock_file_for",
    "log_file_for",
    "package_version",
    "pid_alive",
    "post",
    "proof_failure",
    "proves",
    "read_state",
    "read_state_file",
    "release_lock",
    "remove_state",
    "resolve_state_dir",
    "resolved_store_path",
    "shutdown_daemon",
    "spawn_lock_file_for",
    "start_and_wait",
    "start_daemon",
    "state_file_for",
    "try_lock",
    "valid_nonce",
    "version_key",
    "wait_for_daemon",
    "write_state",
]
