"""A cited file whose whole folder is gone is named missing when the
checkout is known to have held it: by its index, or by a commit HEAD has
been on (`path_history`)."""

from __future__ import annotations

import os
import shutil
import subprocess
from collections.abc import Callable
from pathlib import Path

import pytest

from bettermemory import _caches, path_history
from bettermemory.gitobjects import ObjectReader
from bettermemory.path_history import in_past_head, probe_positions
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


def test_a_checkout_with_no_reflog_keeps_the_older_reading(checkout: Path) -> None:
    _delete_and_commit(checkout)
    (checkout / ".git" / "logs" / "HEAD").unlink()
    assert _missing(checkout) == []


@pytest.mark.parametrize("log", [b"", b"\xff\x00 junk\n", b"a" * 40 + b" " + b"b" * 40])
def test_a_damaged_reflog_keeps_the_older_reading(checkout: Path, log: bytes) -> None:
    _delete_and_commit(checkout)
    (checkout / ".git" / "logs" / "HEAD").write_bytes(log)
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


def test_the_commits_are_read_once_for_a_log(
    checkout: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from bettermemory.githead import locate

    _delete_and_commit(checkout)
    found = locate(checkout)
    assert found is not None
    read: list[str] = []
    real = ObjectReader.commit

    def counted(self: ObjectReader, sha: str) -> object:
        read.append(sha)
        return real(self, sha)

    monkeypatch.setattr(ObjectReader, "commit", counted)
    parts = [b"src", b"worker", b"retry.py"]
    assert in_past_head(found, parts)
    assert len(read) == 2
    assert not in_past_head(found, [b"none", b"x.py"])
    assert in_past_head(found, parts)
    assert len(read) == 2
    _commit(checkout, "the log moves")
    assert in_past_head(found, parts)
    assert len(read) == 5


def test_only_the_end_of_a_long_log_is_read(
    checkout: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _delete_and_commit(checkout)
    log = checkout / ".git" / "logs" / "HEAD"
    newest = log.read_bytes().splitlines(keepends=True)[-1]
    line = newest[41:81] + newest[40:]
    log.write_bytes(log.read_bytes() + line * 20)
    monkeypatch.setattr(path_history, "_LOG_TAIL_BYTES", len(line) * 10)
    assert _missing(checkout) == []


@pytest.mark.parametrize("count", [0, 1, 7, 8, 9, 100, 5000])
def test_the_positions_read_grow_with_the_logarithm(count: int) -> None:
    got = probe_positions(count)
    assert got == sorted(set(got))
    assert all(0 <= at < count for at in got)
    assert len(got) <= 8 + count.bit_length()
    if count:
        assert (got[0], got[-1]) == (0, count - 1)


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
