"""The cost of membership at a known checkout and at scale (RS-F6, design
8.9, RS-F6-P8 and M6), at a reduced size: E16's counters and E29's batch
and witness bound.

E16: a checkout the migration registered is a known checkout at its next
sighting, resolved by its object; from then on a prompt there spawns no
git process and makes a bounded number of stat calls, with hundreds of
other checkouts registered beside it. E29: the first sight of a clone
asks its repository about every project's bounded witness set in one
batch, through the object reader and no git process; 301 sightings at
successive commits keep the witness bound. Git runs with no user or
system configuration and a fixed author; process spawns are counted by
patching `subprocess.Popen`, stat calls by patching `os.stat` and
`os.lstat`, and readlink calls by patching `os.readlink`.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import time
from collections.abc import Callable, Iterator
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import _caches, githead, gitsystem, location, origin
from bettermemory.config import Config
from bettermemory.location import resolve_here
from bettermemory.machine import MachineIdentity, open_machine
from bettermemory.membership import KEEP_OLDEST, WITNESS_BOUND, Membership
from bettermemory.membership_migrate import migrate
from bettermemory.models import Confidence, Memory, Source, generate_ulid
from bettermemory.origin import Origin
from bettermemory.store import Store

from .test_membership_resolution import known_rule

pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")

_NOW = datetime.fromtimestamp(1_800_000_000, tz=timezone.utc)
_URL = "https://example.invalid/acme/game.git"
#: The steady prompt's stat calls at a known checkout with no config file
#: read for its remotes (E16, tests/test_membership_capture.py); each such
#: file adds one (ENG-207), and so does each of the two legacy remote
#: folders every capture states (``remotes``, ``branches``), which
#: `Capture.config_files` lists with them.
_BASE_STATS = 10
#: The steady prompt's further stat calls at a reftable checkout: the
#: ``refs/heads`` file git writes there and the ``refs/heads/.invalid``
#: its HEAD names, which the signature's read of HEAD's chain states, and
#: the git binary, whose version the format's ``extensions.refStorage`` is
#: read by (ENG-227, `gitfile_rule._git_is_at_least`)
#: (`test_head_s_branch_costs_one_git_only_where_its_files_do_not_settle_it`).
_REFTABLE_STATS = 3
#: The steady prompt's readlink calls where the system config is read for
#: a checkout's remotes: on macOS the one that keys git's answer of its
#: system config files on the developer directory (`gitsystem._developer`,
#: ENG-207's review); none elsewhere, and none under GIT_CONFIG_NOSYSTEM.
_DEVELOPER_READLINKS = 1 if gitsystem._MACOS else 0
#: An origin cache hit's stat calls besides one for each config file
#: (`origin._capture_signature`): discovery's 2 (githead's, run for the
#: git directory and again for the signature), HEAD, its ref, packed-refs
#: and config (4), the ref files that decide a branch's short name in its
#: git directory (10 for ``main``), and the probe's 2 of the git
#: directory, and the legacy files git reads the URL of ``origin`` from,
#: ``remotes/origin`` and ``branches/origin`` (2,
#: `location_git.legacy_remote_stamps`); config.worktree is stated only
#: where git reads it (`location_git.repository_config_stamps`, the
#: reviewer's R14). On every Python, since the capture resolves its
#: directory with `os.path.realpath` (`Path.resolve` stats it once more
#: before 3.13).
_ORIGIN_HIT_STATS = 20
#: The legacy remote folders a location capture states with its config
#: files (`gitconfig._legacy_names`), which an origin hit does not.
_LEGACY_FOLDERS = ("remotes", "branches")
#: An origin cache hit's lstat calls besides three for each component of
#: the resolved path: the probes of HEAD's ref (4), of the reading rule
#: (2) and, on githead's POSIX leg alone, of the git directory's owner (4).
_ORIGIN_HIT_LSTATS = {"posix": 10, "off-posix": 6}


def _folders(repo: Path) -> int:
    """The folders at and above `repo`, the file system's root among them:
    a kept capture states the project file in each (`location._files_moved`)."""
    return len(repo.resolve().parts)


@pytest.fixture(autouse=True)
def neutral_git(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """No user or system configuration reaches git, a fixed author and
    committer, and no variable that points git or bettermemory elsewhere."""
    empty = tmp_path / "gitconfig-empty"
    empty.write_text("")
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(empty))
    monkeypatch.setenv("GIT_CONFIG_NOSYSTEM", "1")
    monkeypatch.setenv("GIT_TERMINAL_PROMPT", "0")
    for who in ("AUTHOR", "COMMITTER"):
        monkeypatch.setenv(f"GIT_{who}_NAME", "Fixture")
        monkeypatch.setenv(f"GIT_{who}_EMAIL", "fixture@example.invalid")
    for var in (
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CEILING_DIRECTORIES",
        "GIT_CONFIG",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
        "GIT_AUTHOR_DATE",
        "GIT_COMMITTER_DATE",
        "BETTERMEMORY_WORKSPACE",
    ):
        monkeypatch.delenv(var, raising=False)


def git(cwd: str | Path, *args: str, stdin: str | None = None) -> str:
    """git's stdout, stripped. `stdin` goes in as UTF-8 bytes and the output
    is decoded here, with no text layer between: on Windows one turns each
    newline of a fast-import stream into CRLF, and git then reads the
    branch as ``refs/heads/main`` and a carriage return, which it refuses."""
    done = subprocess.run(
        ["git", *args],
        cwd=cwd,
        capture_output=True,
        input=None if stdin is None else stdin.encode("utf-8"),
        check=False,
    )
    out = done.stdout.decode("utf-8", errors="replace").replace("\r\n", "\n")
    err = done.stderr.decode("utf-8", errors="replace").replace("\r\n", "\n")
    if done.returncode != 0:
        raise AssertionError(f"git {args} failed: {err.strip()}")
    return out.strip()


def make_repo(path: Path, *, commits: int = 2, remote: str | None = None) -> Path:
    path.mkdir(parents=True, exist_ok=True)
    git(path, "init", "-q", "-b", "main")
    (path / "src").mkdir(exist_ok=True)
    marker = f"{os.getpid()}-{time.time_ns()}"
    for i in range(commits):
        (path / "src" / f"mod{i}.py").write_text(f"VALUE = {i}\n")
        (path / "README.md").write_text(f"fixture {path.name} {marker} rev {i}\n")
        git(path, "add", "-A")
        git(path, "commit", "-q", "-m", f"rev {i} {marker}")
    if remote:
        git(path, "remote", "add", "origin", remote)
    return path


class _Counts:
    def __init__(self) -> None:
        self.spawns = 0
        self.stats = 0
        self.lstats = 0
        self.readlinks = 0


@pytest.fixture
def counted(
    monkeypatch: pytest.MonkeyPatch,
) -> Callable[[Callable[[], object]], _Counts]:
    """Run a call with every process spawn (`subprocess.Popen`, which
    `subprocess.run` uses) and every `os.stat`, `os.lstat` and
    `os.readlink` counted, the
    suite's own guard on captures (conftest) set aside so only the
    product's calls count."""
    real_stat, real_lstat, real_popen = os.stat, os.lstat, subprocess.Popen
    real_readlink = os.readlink

    def measure(fn: Callable[[], object]) -> _Counts:
        counts = _Counts()

        def stat(*a: Any, **k: Any) -> os.stat_result:
            counts.stats += 1
            return real_stat(*a, **k)

        def lstat(*a: Any, **k: Any) -> os.stat_result:
            counts.lstats += 1
            return real_lstat(*a, **k)

        def readlink(*a: Any, **k: Any) -> Any:
            counts.readlinks += 1
            return real_readlink(*a, **k)

        class Popen(real_popen):  # type: ignore[valid-type,misc]
            def __init__(self, *a: Any, **k: Any) -> None:
                counts.spawns += 1
                super().__init__(*a, **k)

        with monkeypatch.context() as m:
            for name in ("capture", "_capture_uncached"):
                fn_ = getattr(location, name)
                m.setattr(location, name, getattr(fn_, "__wrapped__", fn_))
            m.setattr(os, "stat", stat)
            m.setattr(os, "lstat", lstat)
            m.setattr(os, "readlink", readlink)
            m.setattr(subprocess, "Popen", Popen)
            fn()
        return counts

    return measure


def _synthetic(
    store: Store, machine: str, *, projects: int, checkouts_each: int
) -> int:
    """`projects` projects at the witness bound, each with
    `checkouts_each` checkouts whose objects exist nowhere, written as
    membership rows in one batch; returns the witnesses written."""
    written = 0
    stamp = "1970-01-01T00:00:00.000Z"
    arrival = store.next_membership_number("project_witnesses", "arrival")
    order = store.next_membership_number("checkout_views", "seen_order")
    with store.batch():
        for i in range(projects):
            pid = f"S{i:05d}"
            store.put_membership(
                "project",
                {
                    "id": pid,
                    "name": f"proj{i}",
                    "merged_into": None,
                    "provisional": None,
                    "parent": None,
                    "tenant": None,
                    "folder": 0,
                    "boundary": 0,
                    "minted": stamp,
                },
            )
            store.put_membership(
                "project_remote",
                {"project": pid, "remote_key": f"example.invalid/org{i}/proj{i}"},
            )
            for _ in range(WITNESS_BOUND):
                store.put_membership(
                    "project_witness",
                    {
                        "project": pid,
                        "commit_id": os.urandom(20).hex(),
                        "arrival": arrival,
                        "source": "synthetic",
                        "fingerprint": None,
                    },
                )
                arrival += 1
                written += 1
            for k in range(checkouts_each):
                kid = f"Z{i:05d}{k:02d}"
                inode = str(10_000_000 + i * 100 + k)
                store.put_membership(
                    "checkout",
                    {
                        "id": kid,
                        "project": pid,
                        "machine": machine,
                        "kind": "primary",
                        "object_device": "7",
                        "object_inode": inode,
                        "object_birth": "1",
                        "common_device": "7",
                        "common_inode": inode,
                        "common_birth": "1",
                        "git_dir": f"/synthetic/{i}/{k}/.git",
                        "token": None,
                        "token_status": "n/a",
                        "stamps_json": [],
                        "last_head": None,
                        "branch": None,
                        "remotes_json": [],
                        "manifest_json": None,
                        "legacy": 0,
                        "retired": 0,
                        "registered": stamp,
                        "unresolved_json": None,
                    },
                )
                store.put_membership(
                    "checkout_view",
                    {
                        "checkout": kid,
                        "machine": machine,
                        "path": f"/synthetic/{i}/{k}",
                        "first_seen": stamp,
                        "last_seen": stamp,
                        "seen_order": order,
                    },
                )
                order += 1
    return written


@pytest.fixture
def lab(tmp_path: Path) -> Iterator[tuple[Store, MachineIdentity, Config]]:
    store = Store(tmp_path / "store")
    yield store, open_machine(tmp_path / "state"), Config()
    store.close()


# ---------------------------------------------------------------------------
# E16: a known checkout
# ---------------------------------------------------------------------------


def test_e16_a_migrated_checkout_is_known_and_costs_no_git(
    tmp_path: Path,
    lab: tuple[Store, MachineIdentity, Config],
    counted: Callable[[Callable[[], object]], _Counts],
) -> None:
    """E16, design 8.9, RS-F6-P8 and M6, among 200 other checkouts: the
    migration's probe spawns no git (the object reader reads the files);
    the checkout it registered is known at its next sighting, resolved by
    its object, which writes its token in the caller's namespace; from
    then on a prompt there spawns no git process and stays within a
    bounded number of stat calls. Without birth time (NFSv3, or
    ``BETTERMEMORY_TEST_NO_BIRTH=1``) the object is proven by witness O
    (decision B18): at the first sighting by the last HEAD the migration
    recorded, since the migration writes no token, and from then on by
    the token that sighting wrote. Measured on macOS (APFS, the test's
    temporary directory), with birth time and without: the migration 0
    spawns; the steady prompt 0 spawns, 13 os.stat and 2 os.lstat calls:
    the 10 and 2 of a checkout no migration registered and no legacy
    remote folder stated (tests/test_membership_capture.py, where the
    ``.git`` entry's ``lstat`` since ENG-206 is the ``stat`` it was), one
    stat for the one config file read for its remote, the global config
    this test names, whose stamp a kept capture is checked against since
    ENG-207 (`test_e16_a_config_file_read_costs_one_stat_and_no_git`),
    and one for each legacy remote folder (ENG-207's review)."""
    store, identity, config = lab
    synthetic = _synthetic(store, identity.id, projects=20, checkouts_each=10)
    repo = make_repo(tmp_path.resolve() / "Developer" / "game", remote=_URL)
    store.put_memory(
        Memory(
            id=generate_ulid(),
            created=_NOW,
            updated=_NOW,
            scopes=["tools"],
            confidence=Confidence.MEDIUM,
            source=Source.EXPLICIT,
            body="memory at game\n",
            origin=Origin(cwd=str(repo), repo=_URL, worktree_root=str(repo)),
        )
    )
    reports = []
    migrating = counted(
        lambda: reports.append(migrate(store, identity, now=lambda: _NOW))
    )
    (report,) = reports
    (root,) = report.roots
    print(
        f"synthetic witnesses={synthetic}; migration: spawns={migrating.spawns} "
        f"stat={migrating.stats} lstat={migrating.lstats}"
    )
    assert migrating.spawns == 0
    assert not (repo / ".git" / "info" / "bettermemory").exists()

    first = resolve_here(store, config, str(repo), identity=identity)
    assert (first.checkout, first.rule) == (
        root.checkout,
        known_rule(repo / ".git", without_birth="last_head"),
    )
    assert (repo / ".git" / "info" / "bettermemory").is_file()
    checkout = Membership(store, identity.id).checkout(str(root.checkout))
    assert checkout.token is not None and checkout.token_status == "written"
    resolve_here(store, config, str(repo), identity=identity)

    results = []
    warm = counted(
        lambda: results.append(
            resolve_here(store, config, str(repo), identity=identity)
        )
    )
    print(
        f"steady: spawns={warm.spawns} stat={warm.stats} lstat={warm.lstats} "
        f"readlink={warm.readlinks}"
    )
    assert results[0].rule == known_rule(repo / ".git")
    assert results[0].checkout == root.checkout
    assert warm.spawns == 0
    # Discovery reads HEAD with lstat, git's test (ENG-193): the total of 12
    # stays, as the steady state's E16 test in test_membership_capture says,
    # with one stat more for each config file read for the remotes besides
    # the repository's own (ENG-207): here the one GIT_CONFIG_GLOBAL names,
    # and the two legacy remote folders git reads a remote from, which no
    # checkout lacks (ENG-207's review).
    files = location.capture(str(repo), write_token=False).config_files
    assert sorted(os.path.basename(p) for p, _ in files) == [
        "branches",
        "gitconfig-empty",
        "remotes",
    ]
    assert warm.stats <= _BASE_STATS + len(files) + _folders(repo)
    assert warm.lstats <= 2
    # GIT_CONFIG_NOSYSTEM: the system config's answer is not asked for.
    assert warm.readlinks == 0


def test_e16_a_config_file_read_costs_one_stat_and_no_git(
    tmp_path: Path,
    lab: tuple[Store, MachineIdentity, Config],
    counted: Callable[[Callable[[], object]], _Counts],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """E16 under the configuration git reads on a developer's machine
    (ENG-207's review, R3 and R4): no variable naming a config file, an
    XDG folder with no config in it, a ``~/.gitconfig`` including a file
    that is not there, and the system files the git on PATH names (on
    macOS the developer directory's and ``/etc/gitconfig``). A kept
    capture is checked against each config file read for its remote and
    the two legacy remote folders, so the steady prompt makes the 10 stat
    calls of a checkout with no remote and one for each of those, no more
    lstat calls, and on macOS the one readlink of the developer
    directory's link that keys the system files' answer; and a new
    process (the caches cleared, as a hook client starts each prompt) asks
    git nothing while the state directory's record of the system files
    stands (`gitsystem`). Measured on macOS: 17 stat, 2 lstat and 1
    readlink calls, 7 files (15 and 5 before the legacy folders were
    stated); the new process 0 spawns."""
    store, identity, config = lab
    repo = make_repo(tmp_path / "game", remote=_URL)
    home = tmp_path / "home"
    (home / ".config" / "git").mkdir(parents=True)
    (home / ".gitconfig").write_text("[include]\n\tpath = ~/.gitconfig.local\n")
    monkeypatch.setenv("HOME", str(home))
    for name in (
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_NOSYSTEM",
        "GIT_CONFIG_SYSTEM",
        "XDG_CONFIG_HOME",
    ):
        monkeypatch.delenv(name, raising=False)
    resolve_here(store, config, str(repo), identity=identity)
    resolve_here(store, config, str(repo), identity=identity)
    files = [p for p, _ in location.capture(str(repo), write_token=False).config_files]
    assert {
        str(home / ".config" / "git" / "config"),
        str(home / ".gitconfig"),
        str(home / ".gitconfig.local"),
    } <= set(files), files
    warm = counted(lambda: resolve_here(store, config, str(repo), identity=identity))
    print(
        f"steady: spawns={warm.spawns} stat={warm.stats} lstat={warm.lstats} "
        f"readlink={warm.readlinks}"
    )
    print(f"config files: {len(files)}")
    assert warm.spawns == 0
    assert warm.stats <= _BASE_STATS + len(files) + _folders(repo)
    assert warm.lstats <= 2
    assert warm.readlinks <= _DEVELOPER_READLINKS

    _caches.clear_all()
    fresh = counted(lambda: location.capture(str(repo), write_token=False))
    print(f"new process: spawns={fresh.spawns}")
    assert fresh.spawns == 0


@pytest.mark.parametrize("onbranch", [False, True])
@pytest.mark.parametrize("backend", ["files", "reftable"])
@pytest.mark.usefixtures("git_answered")
def test_head_s_branch_costs_one_git_only_where_its_files_do_not_settle_it(
    tmp_path: Path,
    lab: tuple[Store, MachineIdentity, Config],
    counted: Callable[[Callable[[], object]], _Counts],
    backend: str,
    onbranch: bool,
) -> None:
    """ENG-207's round 6: an ``onbranch:`` include is matched against the
    branch HEAD names. The files backend's HEAD is read from its files at
    no git; a reftable repository's lives in its tables, and git is asked
    once (``git symbolic-ref -q HEAD``, `location_git._asked_branch`), at
    a capture whose config has such an include and no other. A new
    process's capture makes that one spawn, and the steady prompt none:
    the kept capture is checked against HEAD, the ref files its chain
    read, and for a reftable repository the tables' list and packed-refs,
    as config files, one stat each. Measured on macOS (git 2.54): the new
    process 1 spawn with a reftable HEAD and an include, 0 otherwise; the
    steady prompt 0 spawns, and 13 stat calls with 3 files (no include)
    and 16 with 6 for the files backend, 16 with 3 and 20 with 7 for
    reftable, whose checkout states the ``refs/heads`` stub git writes
    and the ``refs/heads/.invalid`` its HEAD names, and the git binary,
    whose version decides the format's ``extensions.refStorage`` (ENG-227:
    git before 2.44 dies on it, `gitsystem.is_at_least`)
    (`_REFTABLE_STATS`), with or without an include; at 7054bb06, one
    fewer (no binary), and the include had the capture decline."""
    store, identity, config = lab
    repo = tmp_path / "game"
    repo.mkdir()
    made = subprocess.run(
        ["git", "init", "-q", "-b", "main", f"--ref-format={backend}", str(repo)],
        capture_output=True,
        check=False,
    )
    if made.returncode != 0:
        pytest.skip(f"this git makes no {backend} repository")
    git(repo, "commit", "-q", "--allow-empty", "-m", "first")
    git(repo, "remote", "add", "origin", "gh:acme/game")
    if onbranch:
        rules = tmp_path / "rules.inc"
        rules.write_text('[url "https://example.invalid/"]\n\tinsteadOf = gh:\n')
        with open(os.environ["GIT_CONFIG_GLOBAL"], "a", encoding="utf-8") as fh:
            fh.write(f'[includeIf "onbranch:main"]\n\tpath = {rules.as_posix()}\n')
    keys = location.capture(str(repo), write_token=False).remote_keys
    rewritten = "example.invalid/acme/game" in keys
    assert rewritten is onbranch, keys
    assert (git(repo, "ls-remote", "--get-url", "origin") != "gh:acme/game") is onbranch

    _caches.clear_all()
    fresh = counted(lambda: location.capture(str(repo), write_token=False))
    asks = 1 if backend == "reftable" and onbranch else 0
    resolve_here(store, config, str(repo), identity=identity)
    resolve_here(store, config, str(repo), identity=identity)
    warm = counted(lambda: resolve_here(store, config, str(repo), identity=identity))
    files = location.capture(str(repo), write_token=False).config_files
    print(
        f"{backend}, onbranch={onbranch}: new process spawns={fresh.spawns}; "
        f"steady spawns={warm.spawns} stat={warm.stats} lstat={warm.lstats}; "
        f"{len(files)} files"
    )
    assert fresh.spawns == asks
    assert warm.spawns == 0
    stub = _REFTABLE_STATS if backend == "reftable" else 0
    assert warm.stats <= _BASE_STATS + stub + len(files) + _folders(repo)
    assert warm.lstats <= 2


@pytest.mark.skipif(os.name != "posix", reason="counted where a path resolves by lstat")
@pytest.mark.parametrize("leg", ["posix", "off-posix"])
@pytest.mark.parametrize("machine", ["neutral", "developer"])
def test_an_origin_cache_hit_spawns_no_git_and_states_its_signature(
    tmp_path: Path,
    counted: Callable[[Callable[[], object]], _Counts],
    monkeypatch: pytest.MonkeyPatch,
    machine: str,
    leg: str,
) -> None:
    """An origin cache hit (`origin.capture`, ENG-207's review) spawns no
    git and states what its signature holds, bounded so a regression
    fails: `_ORIGIN_HIT_STATS` stat calls, and one for each config file a
    location capture is kept against and the repository's own; three
    lstat calls for each component of the resolved path (the cache's key
    and two discoveries, githead's on POSIX and the file walk off it,
    `githead._POSIX`) and `_ORIGIN_HIT_LSTATS`; and the developer
    directory's readlink where the system config is read. Measured on
    macOS at a path of 10 components: 22 stat (26 with a home folder's
    files and the system's), 40 lstat (36 off POSIX), 1 readlink with the
    system files; the reviewer's 24, 40 and 1 before the repository's
    config was stated, 21 (25) while config.worktree was stated where git
    does not read it, and 20 (24) before the legacy files of ``origin``
    were."""
    if leg == "off-posix":
        monkeypatch.setattr(githead, "_POSIX", False)
    repo = make_repo(tmp_path / "game", remote=_URL)
    if machine == "developer":
        home = tmp_path / "home"
        (home / ".config" / "git").mkdir(parents=True)
        (home / ".gitconfig").write_text("[include]\n\tpath = ~/.gitconfig.local\n")
        monkeypatch.setenv("HOME", str(home))
        for name in ("GIT_CONFIG_GLOBAL", "GIT_CONFIG_NOSYSTEM", "XDG_CONFIG_HOME"):
            monkeypatch.delenv(name, raising=False)
    origin.capture(repo)
    origin.capture(repo)
    hit = counted(lambda: origin.capture(repo))
    files = [
        path
        for path, _ in location.capture(str(repo), write_token=False).config_files
        if os.path.basename(path) not in _LEGACY_FOLDERS
    ]
    components = len(repo.resolve().parts) - 1
    print(
        f"origin hit: spawns={hit.spawns} stat={hit.stats} lstat={hit.lstats} "
        f"readlink={hit.readlinks}; {len(files)} config files, "
        f"{components} components"
    )
    assert hit.spawns == 0
    assert hit.stats <= _ORIGIN_HIT_STATS + len(files) + 1
    assert hit.lstats <= 3 * components + _ORIGIN_HIT_LSTATS[leg]
    assert hit.readlinks <= (_DEVELOPER_READLINKS if machine == "developer" else 0)


# ---------------------------------------------------------------------------
# E29: the first-sight batch and the witness bound
# ---------------------------------------------------------------------------


def test_e29_first_sight_over_thousands_of_witnesses_is_one_batch(
    tmp_path: Path,
    lab: tuple[Store, MachineIdentity, Config],
    counted: Callable[[Callable[[], object]], _Counts],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """E29 (b), design 8.9, at 50 projects of 64 witnesses: the first
    sight of a clone asks its repository about every project's bounded
    set in one call of the history reader, answered by the object reader
    with no git process, and the clone joins by history and remote.
    Measured on macOS (APFS): one call of 3,201 commits, 0 spawns."""
    store, identity, config = lab
    synthetic = _synthetic(store, identity.id, projects=50, checkouts_each=1)
    origin = make_repo(tmp_path.resolve() / "real" / "game", remote=_URL)
    resolve_here(store, config, str(origin), identity=identity)
    clone = tmp_path.resolve() / "real" / "clone"
    git(tmp_path, "clone", "-q", origin.as_uri(), str(clone))
    git(clone, "remote", "set-url", "origin", _URL)
    witnesses = len(store.membership_rows("project_witnesses"))
    assert witnesses == synthetic + 1

    batches: list[int] = []
    real_holds = location.RepositoryHistory.holds

    def holds(self: location.RepositoryHistory, commits: Any) -> set[str]:
        batches.append(len(commits))
        return real_holds(self, commits)

    monkeypatch.setattr(location.RepositoryHistory, "holds", holds)
    results = []
    seen = counted(
        lambda: results.append(
            resolve_here(store, config, str(clone), identity=identity)
        )
    )
    print(
        f"witnesses={witnesses} batches={batches} spawns={seen.spawns} "
        f"stat={seen.stats} lstat={seen.lstats}"
    )
    assert batches == [witnesses]
    assert seen.spawns == 0
    assert results[0].rule == "join:H+R"


def test_e29_301_sightings_keep_the_witness_bound(
    tmp_path: Path, lab: tuple[Store, MachineIdentity, Config]
) -> None:
    """E29 (c), decision D15: a checkout seen at 301 successive commits
    adds each HEAD as a witness and keeps 64 (the 16 oldest always, the
    first sight's HEAD among them, 237 released); a fresh clone of it at
    its newest commit still joins by history and remote."""
    store, identity, config = lab
    repo = make_repo(tmp_path.resolve() / "bound" / "q", commits=1, remote=_URL)
    first_head = git(repo, "rev-parse", "HEAD")
    stream = []
    for i in range(300):
        stream.append(
            "commit refs/heads/main\n"
            f"committer Fixture <fixture@example.invalid> {1_700_000_000 + i} +0000\n"
            f"data {len(f'c{i}')}\nc{i}\n"
            + (f"from {first_head}\n" if i == 0 else "")
            + f"M 644 inline src/x{i}.py\ndata {len(f'X = {i}')}\nX = {i}\n\n"
        )
    git(repo, "fast-import", "--quiet", stdin="".join(stream))
    commits = git(repo, "rev-list", "--reverse", "main").split()
    assert commits[0] == first_head and len(commits) == 301
    ref = repo / ".git" / "refs" / "heads" / "main"
    resolved = []
    for sha in commits:
        # Bytes, so the ref file holds the newline git writes on every
        # platform, not a text layer's CRLF.
        ref.write_bytes(f"{sha}\n".encode("ascii"))
        location.forget()
        resolved.append(resolve_here(store, config, str(repo), identity=identity))
    model = Membership(store, identity.id)
    project = model.canonical(resolved[0].project)
    assert project is not None
    kept = [
        str(r["commit_id"])
        for r in store.membership_rows(
            "project_witnesses", where={"project": project}, order_by=("arrival",)
        )
    ]
    released = len(list(store.membership_log(["witness_released"])))
    print(f"sightings={len(commits)} kept={len(kept)} released={released}")
    assert len(kept) == WITNESS_BOUND
    assert kept[:KEEP_OLDEST] == commits[:KEEP_OLDEST]
    assert kept[KEEP_OLDEST:] == commits[-(WITNESS_BOUND - KEEP_OLDEST) :]
    assert released == len(commits) - WITNESS_BOUND
    clone = tmp_path.resolve() / "bound" / "q-clone"
    git(tmp_path, "clone", "-q", repo.as_uri(), str(clone))
    git(clone, "remote", "set-url", "origin", _URL)
    res = resolve_here(store, config, str(clone), identity=identity)
    assert res.rule == "join:H+R" and model.canonical(res.project) == project
