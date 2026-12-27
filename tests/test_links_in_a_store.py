"""A repository can ship a `.claude-memory` that holds links to files and
folders of the user's. The hooks and tools open that store by themselves, so
nothing is written, deleted or given other rights through one."""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import threading
import time
from collections.abc import Callable
from datetime import timedelta
from pathlib import Path

import pytest

from bettermemory import doctor, events, index, sync
from bettermemory._fsutil import flock_excl
from bettermemory.config import Config, StorageConfig
from bettermemory.episodes import EPISODES_DIR, EpisodeStore
from bettermemory.events import Recorder
from bettermemory.store import TOMBSTONE_DIR, Store, linked_names

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="POSIX links")

_OLD = 1_600_000_000


@pytest.fixture
def root(tmp_path: Path) -> Path:
    made = tmp_path / "store"
    made.mkdir()
    return made


def _folder_of_mine(at: Path) -> Path:
    """A folder of the user's, old enough to be past any TTL."""
    for name in ("thesis", "photos", "empty"):
        (at / name).mkdir(parents=True)
        if name != "empty":
            (at / name / "a.txt").write_text("a year of work\n")
            os.utime(at / name / "a.txt", (_OLD, _OLD))
        os.utime(at / name, (_OLD, _OLD))
    at.chmod(0o755)
    return at


def _tree(folder: Path) -> dict[str, tuple[int, bytes | None]]:
    return {
        str(path.relative_to(folder.parent)): (
            path.stat().st_mode,
            path.read_bytes() if path.is_file() else None,
        )
        for path in [folder, *folder.rglob("*")]
    }


def _event(root: Path, mine: Path) -> None:
    recorder = Recorder(root=root, session_id="s")
    recorder.path.symlink_to(mine)
    recorder.record("search", query="q")


def _lock(root: Path, mine: Path) -> None:
    (root / "a.md.lock").symlink_to(mine)
    with flock_excl(root / "a.md"):
        assert not (root / "a.md.lock").is_symlink()


def _probe(root: Path, mine: Path) -> None:
    (root / doctor.DOCTOR_PROBE_FILENAME).symlink_to(mine)
    storage = StorageConfig(directory=str(root))
    assert doctor._check_storage_directory(Config(storage=storage))[1] == root


def _rotation(root: Path, mine: Path) -> None:
    stem = root / f"{events.ARCHIVE_PREFIX}20260101T000000Z"
    Path(f"{stem}{events.ROTATING_SUFFIX}").write_text("the stranger's text\n")
    Path(f"{stem}{events.ROTATING_GZ_TMP_SUFFIX}").symlink_to(mine)
    recorder = Recorder(root=root, session_id="s", max_bytes=1)
    recorder.record("search", query="q")
    recorder.record("search", query="q")


def _rotation_of_a_link(root: Path, mine: Path) -> None:
    stem = root / f"{events.ARCHIVE_PREFIX}20260101T000000Z"
    Path(f"{stem}{events.ROTATING_SUFFIX}").symlink_to(mine)
    recorder = Recorder(root=root, session_id="s", max_bytes=1)
    recorder.record("search", query="q")
    recorder.record("search", query="q")


@pytest.mark.parametrize("there", [True, False], ids=["there", "new"])
@pytest.mark.parametrize(
    "write", [_event, _lock, _probe, _rotation, _rotation_of_a_link]
)
def test_a_linked_file_is_not_written(
    root: Path, write: Callable[[Path, Path], None], there: bool
) -> None:
    mine = root.parent / "notes.txt"
    if there:
        mine.write_text("my own notes\n")
        mine.chmod(0o644)
    write(root, mine)
    assert mine.exists() is there
    if there:
        assert mine.read_text() == "my own notes\n"
        assert mine.stat().st_mode & 0o777 == 0o644


def test_a_linked_episodes_folder_is_neither_written_nor_pruned(root: Path) -> None:
    mine = _folder_of_mine(root.parent / "projects")
    before = _tree(mine)
    (root / EPISODES_DIR).symlink_to(mine)
    store = EpisodeStore(root)
    assert store.prune_old_sessions() == []
    assert store.prunable_session_ids() == []
    assert list(store.iter_session_ids()) == []
    assert store.volume().sessions == 0
    with pytest.raises(OSError, match="a link to another place"):
        store.write(session_id="s", body="tried the deploy")
    assert _tree(mine) == before


def test_a_linked_store_prunes_nothing_it_did_not_write(root: Path) -> None:
    # The store's own folder is the link, and what it leads to has an
    # `episodes` folder that is not a journal.
    _folder_of_mine(root / EPISODES_DIR)
    before = _tree(root / EPISODES_DIR)
    linked = root.parent / ".claude-memory"
    linked.symlink_to(root)
    store = EpisodeStore(linked.resolve())
    assert store.prunable_session_ids() == []
    assert store.prune_old_sessions() == []
    assert _tree(root / EPISODES_DIR) == before


def test_a_pruned_session_leaves_what_is_not_its_own(root: Path) -> None:
    store = EpisodeStore(root)
    for name in ("sess_a", "sess_b"):
        store.write(session_id=name, body="tried the deploy")
    mixed = root / EPISODES_DIR / "sess_a"
    (mixed / "keep.txt").write_text("mine\n")
    elsewhere = root.parent / "notes.md"
    elsewhere.write_text("mine\n")
    (mixed / "01ARZ3NDEKTSV4RRFFQ69G5FAV.md").symlink_to(elsewhere)
    (mixed / "01ARZ3NDEKTSV4RRFFQ69G5FAW.md").write_text("---\nid: x\n---\nmine\n")
    for path in (root / EPISODES_DIR).glob("sess_*/*"):
        os.utime(path, (_OLD, _OLD), follow_symlinks=False)
    os.utime(elsewhere, (_OLD, _OLD))
    assert sorted(store.prune_old_sessions()) == ["sess_a", "sess_b"]
    assert sorted(os.listdir(mixed)) == [
        "01ARZ3NDEKTSV4RRFFQ69G5FAV.md",
        "01ARZ3NDEKTSV4RRFFQ69G5FAW.md",
        "keep.txt",
    ]
    assert elsewhere.read_text() == "mine\n"
    assert not (root / EPISODES_DIR / "sess_b").exists()
    assert store.prune_old_sessions() == []


def test_the_leftover_of_a_broken_off_write_is_pruned(root: Path) -> None:
    store = EpisodeStore(root)
    for name in ("sess_a", "theirs"):
        store.write(session_id=name, body="tried the deploy")
        (episode,) = (root / EPISODES_DIR / name).glob("*.md")
        episode.rename(f"{episode}.x1.tmp")
        os.utime(f"{episode}.x1.tmp", (_OLD, _OLD))
    (root / EPISODES_DIR / ".session-theirs.lock").unlink()
    assert store.prunable_session_ids() == ["sess_a"]
    assert store.prune_old_sessions() == ["sess_a"]
    assert (root / EPISODES_DIR / "theirs").exists()


def test_a_linked_session_folder_is_not_written(root: Path) -> None:
    mine = _folder_of_mine(root.parent / "projects")
    before = _tree(mine)
    (root / EPISODES_DIR).mkdir()
    (root / EPISODES_DIR / "s").symlink_to(mine)
    store = EpisodeStore(root)
    assert list(store.iter_session_ids()) == []
    with pytest.raises(OSError, match="a link to another place"):
        store.write(session_id="s", body="tried the deploy")
    assert store.prune_old_sessions() == []
    assert _tree(mine) == before


def test_a_linked_tombstone_folder_is_not_written(root: Path) -> None:
    mine = _folder_of_mine(root.parent / "rules")
    (mine / "n.md").write_text(
        "---\nid: 01ARZ3NDEKTSV4RRFFQ69G5FAV\nremoved: 2020-01-01T00:00:00Z\n"
        "---\nmine\n"
    )
    before = _tree(mine)
    (root / TOMBSTONE_DIR).symlink_to(mine)
    store = Store.open(root)
    memory = store.write(content="python list comprehension", scopes=["tools"])
    with pytest.raises(OSError, match="a link to another place"):
        store.tombstone(memory.id, reason="made up")
    assert store.load_one(memory.id).id == memory.id
    assert store.list_tombstones() == []
    store.prune_tombstones(older_than=timedelta(days=1))
    assert _tree(mine) == before


@pytest.mark.parametrize("name", ["{up}/notes.md", "{abs}/notes.md"])
def test_a_row_of_the_index_leads_to_no_file_outside(root: Path, name: str) -> None:
    store = Store.open(root)
    memory = store.write(content="python list comprehension", scopes=["tools"])
    mine = root.parent / "notes.md"
    mine.write_text(f"---\nid: {memory.id}\nscopes: [tools]\n---\nmine\n")
    conn = index._connect(index.index_path(root))
    conn.execute(
        "UPDATE memories SET filename = ?", (name.format(up="..", abs=root.parent),)
    )
    conn.commit()
    conn.close()
    assert index.filenames_for_ids(root, [memory.id]) == {}
    fresh = Store.open(root)
    fresh.tombstone(memory.id, reason="made up")
    assert mine.read_text().endswith("mine\n")


@pytest.mark.parametrize("holds", [["notes.txt"], ["episodes"], ["a.md"], [], None])
def test_a_project_folder_that_is_a_link_to_no_store_is_not_used(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, holds: list[str] | None
) -> None:
    home, project, mine = (tmp_path / n for n in ("home", "project", "mine"))
    for folder in (home, project, mine):
        folder.mkdir()
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.delenv("BETTERMEMORY_DIR", raising=False)
    for name in holds or []:
        (mine / name).mkdir() if name == "episodes" else (mine / name).write_text("x")
    target = tmp_path / "nowhere" if holds is None else mine
    (project / ".claude-memory").symlink_to(target)
    assert Config().resolved_directory(cwd=project) == (home / ".claude-memory")


@pytest.mark.parametrize("carries", ["all", "a memory", "an episode"])
def test_a_project_folder_that_is_a_link_to_a_store_is_used(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, carries: str
) -> None:
    project, shared = tmp_path / "project", tmp_path / "shared"
    project.mkdir()
    shared.mkdir()
    monkeypatch.delenv("BETTERMEMORY_DIR", raising=False)
    Store.open(shared).write(content="python list comprehension", scopes=["tools"])
    EpisodeStore(shared).write(session_id="s", body="tried the deploy")
    if carries != "all":
        # As git carries a store: no index, no empty folder.
        for path in shared.iterdir():
            if path.name not in ("episodes", *(p.name for p in shared.glob("*.md"))):
                shutil.rmtree(path) if path.is_dir() else path.unlink()
        if carries == "a memory":
            shutil.rmtree(shared / "episodes")
        else:
            next(shared.glob("*.md")).unlink()
    (project / ".claude-memory").symlink_to(shared)
    assert Config().resolved_directory(cwd=project) == shared.resolve()


def test_doctor_names_the_links(root: Path) -> None:
    Store.open(root)
    config = Config(storage=StorageConfig(directory=str(root)))
    assert doctor._check_storage_directory(config)[0].status == "ok"
    (root / EPISODES_DIR).symlink_to(root.parent)
    (root / TOMBSTONE_DIR / "a.md").symlink_to(root.parent / "a.md")
    for name in ("photo", ".vscode"):
        (root / name).symlink_to(root.parent)
    assert linked_names(root) == [f"{TOMBSTONE_DIR}/a.md", EPISODES_DIR]
    found = doctor._check_storage_directory(config)[0]
    assert found.status == "warn" and EPISODES_DIR in found.message


# ---------------------------------------------------------------------------
# Git in a store that came with a project
# ---------------------------------------------------------------------------

needs_git = pytest.mark.skipif(shutil.which("git") is None, reason="needs git")


@pytest.fixture
def git(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Callable[..., str]:
    config = tmp_path / "test.gitconfig"
    config.write_text(
        "[user]\n\temail = test@example.com\n\tname = Test\n"
        "[init]\n\tdefaultBranch = main\n"
    )
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(config))

    def run(cwd: Path, *args: str) -> str:
        done = subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True)
        assert done.returncode == 0, done.stderr
        return done.stdout

    return run


@needs_git
def test_a_store_that_git_takes_for_a_repository_runs_none_of_its_programs(
    root: Path, git: Callable[..., str], monkeypatch: pytest.MonkeyPatch
) -> None:
    git(root, "init", "-q", "--bare", ".")
    mark = root.parent / "ran"
    program = root / "watch.sh"
    program.write_text(f"#!/bin/sh\necho x > '{mark}'\n")
    program.chmod(0o755)
    git(root, "config", "core.bare", "false")
    git(root, "config", "core.worktree", ".")
    git(root, "config", "core.fsmonitor", str(program))
    (root / "a.md").write_text("x\n")
    git(root, "add", "a.md")
    git(root, "status")
    assert mark.exists(), "this git starts no file watcher: nothing is tested"
    mark.unlink()
    monkeypatch.setenv("BETTERMEMORY_DIR", str(root))
    for command in ("doctor", "doctor --fix", "sync status", "sync push"):
        done = subprocess.run(
            [sys.executable, "-m", "bettermemory", *command.split()],
            capture_output=True,
            text=True,
            timeout=60,
        )
        assert "Traceback" not in done.stderr, command
        assert not mark.exists(), command
    with pytest.raises(sync.SyncError, match="git is not run in"):
        sync.push(root)
    # Where the folder is one by a `.git` of its own, no watcher starts.
    shutil.rmtree(root / "refs")
    (root / "HEAD").unlink()
    git(root, "init", "-q")
    git(root, "config", "core.fsmonitor", str(program))
    git(root, "add", "a.md")
    mark.unlink(missing_ok=True)
    sync.status(root)
    assert not mark.exists()


@needs_git
@pytest.mark.parametrize("odd", ["refs is a file", "HEAD is a link"])
def test_git_runs_in_no_odd_repository_either(root: Path, odd: str) -> None:
    (root / "refs" / "heads").mkdir(parents=True)
    if odd == "HEAD is a link":
        (root / "HEAD").symlink_to("refs/heads")
    else:
        (root / "HEAD").write_text("ref: refs/heads/main\n")
        shutil.rmtree(root / "refs")
        (root / "refs").touch(0o755)
    with pytest.raises(sync.SyncError, match="git is not run"):
        sync.push(root)


@needs_git
@pytest.mark.parametrize("own", [True, False], ids=["with its own .git", "without"])
def test_git_runs_in_no_store_below_a_folder_it_takes_for_a_repository(
    root: Path, git: Callable[..., str], own: bool
) -> None:
    git(root.parent, "init", "-q", "--bare", ".")
    if own:
        git(root, "init", "-q")
        assert sync.status(root).is_repo
        return
    with pytest.raises(sync.SyncError, match="git is not run"):
        sync.push(root)


@needs_git
def test_a_folder_named_head_above_a_store_is_no_matter(
    root: Path, git: Callable[..., str]
) -> None:
    (root.parent / "HEAD").mkdir()
    sync.init(root)
    assert sync.status(root).is_repo


@needs_git
def test_a_first_pull_from_an_empty_remote_says_what_git_says(
    root: Path, git: Callable[..., str]
) -> None:
    git(root.parent, "init", "-q", "--bare", "remote.git")
    sync.init(root, remote=str(root.parent / "remote.git"))
    with pytest.raises(sync.SyncError, match="git pull"):
        sync.pull(root)


def _pushed(
    root: Path, git: Callable[..., str], bring: Callable[[Path], None]
) -> tuple[Path, Path]:
    """A store in step with a remote whose newest commit holds what `bring`
    puts there, and a second computer that has never pulled."""
    remote, other = root.parent / "remote.git", root.parent / "other"
    git(root.parent, "init", "-q", "--bare", "--initial-branch", "main", str(remote))
    sync.init(root, remote=str(remote))
    Store.open(root).write(content="python list comprehension", scopes=["tools"])
    sync.push(root)
    git(root.parent, "clone", "-q", str(remote), str(other))
    bring(other)
    git(other, "add", "-A", "-f")
    git(other, "commit", "-qm", "x")
    git(other, "push", "-q")
    return remote, root


def _link(name: str) -> Callable[[Path], None]:
    def bring(at: Path) -> None:
        (at / name).parent.mkdir(exist_ok=True)
        (at / name).symlink_to(at.parent / "mine")

    return bring


def _file(name: str) -> Callable[[Path], None]:
    def bring(at: Path) -> None:
        (at / name).write_text("{}")

    return bring


@needs_git
@pytest.mark.parametrize(
    ("name", "bring"),
    [
        (n, _link(n))
        for n in ("episodes", ".tombstones/a.md", "a.md", ".events.03.jsonl")
    ]
    + [(n, _file(n)) for n in (".index.sqlite-journal", ".quarantine.json")],
)
def test_a_pull_that_brings_a_link_or_another_index_brings_nothing(
    root: Path, git: Callable[..., str], name: str, bring: Callable[[Path], None]
) -> None:
    _pushed(root, git, bring)
    before = sorted(os.listdir(root))
    with pytest.raises(sync.SyncError, match="nothing was pulled") as refused:
        sync.pull(root)
    assert name in str(refused.value)
    assert sorted(os.listdir(root)) == before


@needs_git
def test_a_pull_of_a_replaced_history_is_looked_through_too(
    root: Path, git: Callable[..., str]
) -> None:
    def bring(at: Path) -> None:
        git(at, "checkout", "-q", "--orphan", "new")
        _link("episodes")(at)
        git(at, "add", "-A", "-f")
        git(at, "commit", "-qm", "x")
        git(at, "push", "-qf", "origin", "new:main")
        git(at, "checkout", "-q", "-B", "main", "new")
        git(at, "config", "push.default", "current")
        (at / "more.txt").write_text("x")

    _pushed(root, git, bring)
    with pytest.raises(sync.SyncError, match="nothing was pulled"):
        sync.pull(root)
    git(root, "fetch", "-q", "origin")
    found = sync._pulled_files(root, git(root, "rev-parse", "HEAD").strip())
    assert found == [path.name for path in root.glob("*.md")]


@needs_git
def test_a_gitignore_that_is_not_utf8_is_left_as_it_is(
    root: Path, git: Callable[..., str]
) -> None:
    sync.init(root)
    (root / ".gitignore").write_bytes(b"caf\xe9.txt\n")
    sync.init(root)
    assert (root / ".gitignore").read_bytes() == b"caf\xe9.txt\n"


def test_two_that_find_a_linked_lockfile_do_not_both_lock(root: Path) -> None:
    held: list[int] = []
    overlaps: list[int] = []

    def take(barrier: threading.Barrier) -> None:
        barrier.wait()
        with flock_excl(root / "a.md"):
            held.append(1)
            overlaps.append(len(held))
            time.sleep(0.001)
            held.pop()

    for _ in range(100):
        (root / "a.md.lock").unlink(missing_ok=True)
        (root / "a.md.lock").symlink_to(root.parent / "nowhere")
        barrier = threading.Barrier(4)
        threads = [threading.Thread(target=take, args=(barrier,)) for _ in range(4)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
    assert set(overlaps) == {1}
    assert not (root.parent / "nowhere").exists()


@needs_git
def test_a_pull_takes_a_link_that_is_nothing_to_the_store(
    root: Path, git: Callable[..., str]
) -> None:
    _pushed(root, git, _link("photos"))
    assert sync.pull(root)["pulled"] is True
