"""A cited file whose whole folder is gone is named missing when the
checkout is known to have held it: by its index, or by a commit HEAD
descends from (`path_history`)."""

from __future__ import annotations

import os
import shutil
import subprocess
from collections.abc import Callable
from pathlib import Path

import pytest

from bettermemory import _caches, path_history
from bettermemory.gitobjects import ObjectReader
from bettermemory.path_history import in_past_head
from bettermemory.verify_anchoring import ClaimAnchor, detect_path_drift

BODY = "Retries live in src/worker/retry.py, and config in src/settings.toml."


def _git(cwd: Path, *args: str) -> None:
    subprocess.run(
        ["git", "-c", "user.name=T", "-c", "user.email=t@example.invalid", *args],
        cwd=cwd,
        check=True,
        capture_output=True,
    )


def _commit(cwd: Path, note: str = "c") -> None:
    _git(cwd, "add", "-A")
    _git(cwd, "commit", "-q", "--no-gpg-sign", "--allow-empty", "-m", note)


@pytest.fixture
def checkout(tmp_path: Path) -> Path:
    """A repository holding ``src/worker/retry.py`` in its first commit."""
    root = tmp_path / "repo"
    (root / "src" / "worker").mkdir(parents=True)
    (root / "src" / "worker" / "retry.py").write_text("def retry(): ...\n")
    (root / "src" / "settings.toml").write_text("a = 1\n")
    _git(tmp_path, "init", "-q", "-b", "main", str(root))
    _commit(root)
    _caches.clear_all()
    return root


def _missing(root: Path, body: str = BODY) -> list[str]:
    report = detect_path_drift(body, worktree_root=root)
    return [Path(p).relative_to(root).as_posix() for p in report.missing]


def _delete(root: Path) -> None:
    shutil.rmtree(root / "src" / "worker")


def _delete_and_stage(root: Path) -> None:
    _delete(root)
    _git(root, "add", "-A")


def _delete_and_commit(root: Path) -> None:
    _delete(root)
    _commit(root)


def _rename_and_commit(root: Path) -> None:
    (root / "src" / "worker").rename(root / "src" / "jobs")
    _commit(root)


def _delete_and_commit_on(root: Path) -> None:
    _delete_and_commit(root)
    for n in range(12):
        _commit(root, f"later {n}")


def _delete_on_a_merged_branch(root: Path) -> None:
    _git(root, "switch", "-q", "-c", "side")
    _delete_and_commit(root)
    _git(root, "switch", "-q", "main")
    _git(root, "merge", "-q", "--no-ff", "--no-gpg-sign", "-m", "m", "side")
    _git(root, "branch", "-q", "-D", "side")


def _delete_and_pack(root: Path) -> None:
    _delete_and_commit(root)
    _git(root, "gc", "-q")


@pytest.mark.parametrize(
    "gone",
    [
        _delete,
        _delete_and_stage,
        _delete_and_commit,
        _rename_and_commit,
        _delete_and_commit_on,
        _delete_on_a_merged_branch,
        _delete_and_pack,
    ],
)
def test_a_deleted_folder_leaves_its_files_missing(
    checkout: Path, gone: Callable[[Path], None]
) -> None:
    assert _missing(checkout) == []
    gone(checkout)
    assert _missing(checkout) == ["src/worker/retry.py"]


def test_the_claim_anchor_reads_it_the_same(checkout: Path) -> None:
    _delete_and_commit(checkout)
    anchor = ClaimAnchor(root=str(checkout), rule="home_checkout")
    report = detect_path_drift(BODY, anchor=anchor)
    assert [Path(p).name for p in report.missing] == ["retry.py"]


def test_a_path_no_commit_held_stays_unreported(checkout: Path) -> None:
    """`rot/run.py` was written from inside `bench/`: nothing says it named
    a file here, so nothing is reported."""
    _delete_and_commit(checkout)
    assert _missing(checkout, "Entry point is rot/run.py these days.") == []


def test_a_citation_another_folder_still_answers_is_not_reported(
    checkout: Path,
) -> None:
    """`worker/retry.py` left the root when the project moved under `app/`;
    the citation still names the file there."""
    (checkout / "worker").mkdir()
    (checkout / "worker" / "run.py").write_text("x\n")
    _commit(checkout)
    (checkout / "app").mkdir()
    (checkout / "worker").rename(checkout / "app" / "worker")
    _commit(checkout)
    assert _missing(checkout, "Start it with worker/run.py.") == []


def test_a_folder_the_sparse_patterns_leave_out_is_not_reported(
    checkout: Path,
) -> None:
    (checkout / "docs").mkdir()
    (checkout / "docs" / "a.md").write_text("a\n")
    _commit(checkout)
    _git(checkout, "sparse-checkout", "set", "docs")
    assert not (checkout / "src" / "worker").exists()
    assert _missing(checkout) == []


def _on_another_branch(root: Path) -> None:
    """`extra/` is on `side` alone; `main` is checked out again."""
    _git(root, "switch", "-q", "-c", "side")
    (root / "extra").mkdir()
    (root / "extra" / "tool.py").write_text("x\n")
    _commit(root)
    _git(root, "switch", "-q", "main")


def _on_a_deleted_branch(root: Path) -> None:
    _on_another_branch(root)
    _git(root, "branch", "-q", "-D", "side")


def _on_an_orphan_branch(root: Path) -> None:
    _git(root, "switch", "-q", "--orphan", "pages")
    (root / "extra").mkdir()
    (root / "extra" / "tool.py").write_text("x\n")
    _commit(root)
    _git(root, "switch", "-q", "main")


def _in_another_worktree(root: Path) -> None:
    _on_another_branch(root)
    _git(root, "worktree", "add", "-q", str(root.parent / "side"), "side")


@pytest.mark.parametrize(
    "elsewhere",
    [
        _on_another_branch,
        _on_a_deleted_branch,
        _on_an_orphan_branch,
        _in_another_worktree,
    ],
)
def test_a_folder_only_another_branch_held_is_not_reported(
    checkout: Path, elsewhere: Callable[[Path], None]
) -> None:
    """The checkout stood on the commit once, and nothing was deleted."""
    elsewhere(checkout)
    assert not (checkout / "extra").exists()
    assert _missing(checkout, "The tool is extra/tool.py, run by hand.") == []


def test_a_clone_made_after_the_deletion_reads_the_same(checkout: Path) -> None:
    _delete_and_commit(checkout)
    clone = checkout.parent / "clone"
    _git(checkout, "clone", "-q", str(checkout), str(clone))
    assert _missing(clone) == ["src/worker/retry.py"]


def test_a_worktree_made_after_the_deletion_reads_the_same(checkout: Path) -> None:
    _delete_and_commit(checkout)
    tree = checkout.parent / "tree"
    _git(checkout, "worktree", "add", "-q", "-b", "later", str(tree))
    assert _missing(tree) == ["src/worker/retry.py"]


def test_a_shallow_clone_keeps_the_older_reading_until_it_is_whole(
    checkout: Path,
) -> None:
    _delete_and_commit(checkout)
    clone = checkout.parent / "shallow"
    _git(checkout, "clone", "-q", "--depth=1", checkout.as_uri(), str(clone))
    assert _missing(clone) == []
    # The rest arrives behind the same HEAD, in one process.
    _git(clone, "fetch", "-q", "--unshallow")
    assert _missing(clone) == ["src/worker/retry.py"]


def test_the_answer_holds_as_commits_land_until_the_limit(
    checkout: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(path_history, "WALK_LIMIT", 6)
    _delete_and_commit(checkout)
    got = []
    for n in range(7):
        got.append(bool(_missing(checkout)))
        _commit(checkout, f"later {n}")
    assert got == [True] * 5 + [False] * 2


def test_a_folder_of_many_entries_is_read_to_its_bound(
    checkout: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The root holds one entry in each commit; the newest trees are read."""
    _delete_and_commit(checkout)
    monkeypatch.setattr(path_history, "_ENTRY_LIMIT", 1)
    assert _missing(checkout) == []
    _caches.clear_all()
    monkeypatch.setattr(path_history, "_ENTRY_LIMIT", 3)
    assert _missing(checkout) == ["src/worker/retry.py"]


def test_an_unborn_head_reports_nothing(checkout: Path) -> None:
    _git(checkout, "switch", "-q", "--orphan", "empty")
    assert _missing(checkout) == []


@pytest.mark.skipif(os.name == "nt", reason="links need a privilege on Windows")
def test_a_link_whose_target_is_away_is_not_reported(
    checkout: Path, tmp_path: Path
) -> None:
    """The folder moved to another disk, which is not mounted now."""
    _delete(checkout)
    (checkout / "src" / "worker").symlink_to(tmp_path / "disk" / "worker")
    assert _missing(checkout) == []
    _commit(checkout)
    assert _missing(checkout) == []


def test_a_submodule_not_checked_out_is_not_reported(checkout: Path) -> None:
    """The folder became a submodule, whose own files say what it holds."""
    deep = checkout / "src" / "worker" / "deep"
    deep.mkdir()
    (deep / "a.py").write_text("x\n")
    _commit(checkout)
    _delete(checkout)
    _git(checkout, "add", "-A")
    _git(
        checkout,
        "update-index",
        "--add",
        "--cacheinfo",
        f"160000,{'1' * 40},src/worker",
    )
    _git(checkout, "commit", "-q", "--no-gpg-sign", "-m", "submodule")
    (checkout / "src" / "worker").mkdir()
    assert _missing(checkout, "The steps are in src/worker/deep/a.py.") == []


@pytest.mark.skipif(not hasattr(os, "mkfifo"), reason="no FIFOs here")
@pytest.mark.parametrize("name", ["index", "config"])
def test_a_fifo_for_the_index_does_not_hold_the_read(checkout: Path, name: str) -> None:
    _delete_and_commit(checkout)
    path = checkout / ".git" / name
    path.unlink()
    make_fifo = getattr(os, "mkfifo")
    make_fifo(path)
    assert _missing(checkout) == []


def test_a_damaged_object_keeps_the_older_reading(checkout: Path) -> None:
    _delete_and_commit(checkout)
    for path in (checkout / ".git" / "objects").glob("??/*"):
        path.chmod(0o644)
        path.write_bytes(b"not an object")
    assert _missing(checkout) == []


def test_no_git_process_runs(checkout: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    _delete_and_commit(checkout)

    def refuse(*args: object, **kwargs: object) -> None:
        raise AssertionError("a process was started")

    monkeypatch.setattr(subprocess, "Popen", refuse)
    assert _missing(checkout) == ["src/worker/retry.py"]


def test_the_history_is_read_once_for_a_head(
    checkout: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from bettermemory.githead import locate

    _delete_and_commit(checkout)
    found = locate(checkout)
    assert found is not None
    read: list[str] = []
    real = ObjectReader.read

    def counted(self: ObjectReader, sha: str, **kwargs: int) -> object:
        read.append(sha)
        return real(self, sha, **kwargs)

    monkeypatch.setattr(ObjectReader, "read", counted)
    # Two commits, their roots, their `src`, and the one `src/worker`.
    assert in_past_head(found, [b"src", b"worker", b"retry.py"])
    assert len(read) == 7
    assert not in_past_head(found, [b"src", b"worker", b"none.py"])
    assert not in_past_head(found, [b"src", b"none", b"x.py"])
    assert not in_past_head(found, [b"none", b"x.py"])
    assert not in_past_head(found, [b"src", b"settings.toml", b"x.py"])
    assert len(read) == 7
    _commit(checkout, "head moves")
    assert in_past_head(found, [b"src", b"worker", b"retry.py"])
    assert len(read) == 15


@pytest.mark.skipif(os.name == "nt", reason="Windows allows no such name")
def test_a_name_that_is_not_utf_8_is_read(checkout: Path) -> None:
    from bettermemory.githead import locate

    folder = os.path.join(os.fsencode(checkout), b"caf\xe9")
    try:
        os.mkdir(folder)
    except OSError:
        pytest.skip("this file system refuses the name")
    with open(os.path.join(folder, b"a.py"), "wb") as fh:
        fh.write(b"x\n")
    _commit(checkout)
    shutil.rmtree(folder)
    _commit(checkout)
    found = locate(checkout)
    assert found is not None
    assert in_past_head(found, [b"caf\xe9", b"a.py"])
    assert not in_past_head(found, [b"cafe", b"a.py"])
