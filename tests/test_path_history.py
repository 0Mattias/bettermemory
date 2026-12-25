"""A cited file that is not there is named missing when the checkout is
known to have held it: by its index, or by a commit HEAD descends from
(`path_history`). A file no commit here held is not, and neither is one the
record itself says is gone."""

from __future__ import annotations

import os
import shutil
import subprocess
from collections.abc import Callable
from datetime import datetime, timezone
from pathlib import Path

import pytest

from bettermemory import _caches, path_history
from bettermemory.attestation_paths import absent_paths
from bettermemory.gitobjects import ObjectReader
from bettermemory.models import Memory
from bettermemory.path_history import in_past_head
from bettermemory.search import _build_hit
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


# A file that is not there while its folder is.

HERE = "Defaults live in src/settings.toml."


def _missing_at_home(root: Path, body: str) -> list[str]:
    """What the read a homed record gets says is missing or unconfirmed."""
    report = detect_path_drift(
        body, anchor=ClaimAnchor(root=str(root), rule="home_checkout")
    )
    assert report.claim_anchored_missing == report.missing
    return [
        Path(p).relative_to(root).as_posix()
        for p in (*report.missing, *report.unconfirmed)
    ]


def _file_on_another_branch(root: Path) -> None:
    _git(root, "switch", "-q", "-c", "side")
    (root / "src" / "tool.py").write_text("x\n")
    _commit(root)
    _git(root, "switch", "-q", "main")


def _ignored_and_cleaned(root: Path) -> None:
    (root / ".gitignore").write_text("src/tool.py\n")
    _commit(root)
    (root / "src" / "tool.py").write_text("built\n")
    _git(root, "clean", "-fdXq")


def _in_a_folder_further_down(root: Path) -> None:
    (root / "pkg" / "src").mkdir(parents=True)
    (root / "pkg" / "src" / "tool.py").write_text("x\n")
    _commit(root)


def _never_written(root: Path) -> None:
    """Planned, or another project's: the repository has no word of it."""


@pytest.mark.parametrize("read", [_missing, _missing_at_home])
@pytest.mark.parametrize(
    "elsewhere",
    [
        _file_on_another_branch,
        _ignored_and_cleaned,
        _in_a_folder_further_down,
        _never_written,
    ],
)
def test_a_file_never_here_is_not_reported_for_its_folder(
    checkout: Path,
    elsewhere: Callable[[Path], None],
    read: Callable[[Path, str], list[str]],
) -> None:
    elsewhere(checkout)
    assert (checkout / "src").is_dir()
    assert not (checkout / "src" / "tool.py").exists()
    assert read(checkout, "The tool is src/tool.py.") == []


def _remove(root: Path) -> None:
    (root / "src" / "settings.toml").unlink()


def _remove_and_stage(root: Path) -> None:
    _git(root, "rm", "-q", "src/settings.toml")


def _remove_and_commit(root: Path) -> None:
    _remove(root)
    _commit(root)


def _move_beside(root: Path) -> None:
    _git(root, "mv", "src/settings.toml", "src/defaults.toml")
    _commit(root)


def _move_under_a_package(root: Path) -> None:
    """The new path ends in the old one, and still is not the old one."""
    (root / "pkg" / "src").mkdir(parents=True)
    _git(root, "mv", "src/settings.toml", "pkg/src/settings.toml")
    _commit(root)


@pytest.mark.parametrize("read", [_missing, _missing_at_home])
@pytest.mark.parametrize(
    "gone",
    [
        _remove,
        _remove_and_stage,
        _remove_and_commit,
        _move_beside,
        _move_under_a_package,
    ],
)
def test_a_file_deleted_or_moved_is_missing_while_its_folder_stays(
    checkout: Path,
    gone: Callable[[Path], None],
    read: Callable[[Path, str], list[str]],
) -> None:
    assert read(checkout, HERE) == []
    gone(checkout)
    assert (checkout / "src").is_dir()
    assert read(checkout, HERE) == ["src/settings.toml"]


def test_a_file_made_and_deleted_without_a_commit_is_not_reported(
    checkout: Path,
) -> None:
    """Nothing tells it from a planned one, unless a verify attested it."""
    (checkout / "src" / "draft.py").write_text("x\n")
    (checkout / "src" / "draft.py").unlink()
    body = "The draft is src/draft.py."
    assert _missing(checkout, body) == []
    report = detect_path_drift(
        body, worktree_root=checkout, verified_paths=["src/draft.py"]
    )
    assert [Path(p).name for p in report.claim_anchored_missing] == ["draft.py"]


def test_outside_a_repository_the_folder_answers(tmp_path: Path) -> None:
    (tmp_path / "src").mkdir()
    body = "The tool is src/tool.py, its notes are lore/tool.md."
    assert _missing(tmp_path, body) == ["src/tool.py"]


@pytest.mark.parametrize("unread", ["index", "HEAD"])
def test_a_repository_that_does_not_answer_leaves_it_to_the_folder(
    checkout: Path, unread: str
) -> None:
    """An index with no reading, and a HEAD that names no ref in the files
    (as a reftable repository's does)."""
    _remove_and_commit(checkout)
    text = {"index": "not an index", "HEAD": "ref: refs/heads/.invalid\n"}[unread]
    (checkout / ".git" / unread).write_text(text)
    body = HERE + " Retries once lived in lore/retry.py."
    assert _missing(checkout, body) == ["src/settings.toml"]


def test_a_file_the_sparse_patterns_leave_out_stays_unconfirmed(
    checkout: Path,
) -> None:
    _git(checkout, "sparse-checkout", "set", "--no-cone", "/*", "!/src/settings.toml")
    assert (checkout / "src").is_dir()
    assert not (checkout / "src" / "settings.toml").exists()
    anchor = ClaimAnchor(root=str(checkout), rule="home_checkout")
    report = detect_path_drift(HERE, anchor=anchor)
    assert report.missing == ()
    assert report.unconfirmed_reasons == ("sparse_checkout",)


# A file name alone, with no folder.

ALONE = "The ramp table is in motor.py, and `make` reads Makefile."


def _with_root_files(root: Path) -> None:
    (root / "motor.py").write_text("x\n")
    (root / "Makefile").write_text("all:\n")
    _commit(root)


@pytest.mark.parametrize("read", [_missing, _missing_at_home])
@pytest.mark.parametrize("step", ["delete", "stage", "commit"])
def test_a_deleted_file_at_the_root_is_missing_by_its_name(
    checkout: Path, step: str, read: Callable[[Path, str], list[str]]
) -> None:
    _with_root_files(checkout)
    assert read(checkout, ALONE) == []
    for name in ("motor.py", "Makefile"):
        (checkout / name).unlink()
    if step != "delete":
        _git(checkout, "add", "-A")
    if step == "commit":
        _commit(checkout)
    assert read(checkout, ALONE) == ["motor.py", "Makefile"]


@pytest.mark.parametrize(
    "move", [("motor.py", "src/motor.py"), ("motor.py", "Motor.py")]
)
def test_a_name_another_file_has_is_not_reported(
    checkout: Path, move: tuple[str, str]
) -> None:
    """It moved there, or the text means that one."""
    _with_root_files(checkout)
    _git(checkout, "mv", *move)
    _commit(checkout)
    assert _missing(checkout, ALONE) == []


def test_a_name_the_root_never_held_is_not_reported(checkout: Path) -> None:
    """`settings.toml` was tracked, below a folder."""
    _remove_and_commit(checkout)
    body = (
        "Node.js 20.11.x, e.g. v1.2.3 or pypi.org; setup.py, Dockerfile and "
        "settings.toml are another project's."
    )
    assert _missing(checkout, body) == []


def test_a_name_says_nothing_where_git_does_not_answer(
    checkout: Path, tmp_path: Path
) -> None:
    assert _missing(tmp_path, ALONE) == []
    _with_root_files(checkout)
    _git(checkout, "rm", "-q", "motor.py")
    assert _missing(checkout, ALONE) == ["motor.py"]
    (checkout / ".git" / "index").write_text("not an index")
    assert _missing(checkout, ALONE) == []


def test_names_leave_the_budget_to_the_paths(checkout: Path) -> None:
    _remove_and_commit(checkout)
    names = " ".join(f"part{i}.py" for i in range(20))
    assert _missing(checkout, f"{names} {HERE}") == ["src/settings.toml"]


def test_a_name_that_is_there_is_no_path_to_attest(checkout: Path) -> None:
    """A verify that attests nothing is refused for the paths a body cites
    that resolve; a name in passing is not one."""
    _with_root_files(checkout)
    assert detect_path_drift(ALONE, worktree_root=checkout).checked == ()


# A record whose own claim says the file is gone.

GONE = "We removed src/settings.toml on purpose; the defaults are in code."


def _record(**fields: object) -> Memory:
    now = datetime(2026, 12, 1, tzinfo=timezone.utc)
    return Memory.model_validate(
        {
            "id": "01HX0000000000000000000000",
            "created": now,
            "updated": now,
            "scopes": ["projects:x"],
            "source": "explicit-statement",
            "confidence": "high",
            "body": GONE,
            **fields,
        }
    )


def test_an_absence_claim_that_holds_is_no_drift(checkout: Path) -> None:
    _remove_and_commit(checkout)
    anchor = ClaimAnchor(root=str(checkout), rule="home_checkout")
    silent = _build_hit(_record(), 1.0, [], query_unique=1, anchor=anchor)
    assert len(silent.path_drift_missing_paths) == 1
    record = _record(claims=["!src/settings.toml", "src/worker/retry.py"])
    hit = _build_hit(record, 1.0, [], query_unique=1, anchor=anchor)
    assert hit.path_drift_missing_paths == []
    assert [Path(p).name for p in hit.path_drift_expected_absent_paths] == [
        "settings.toml"
    ]


def test_an_absence_claim_warns_when_the_file_is_back(checkout: Path) -> None:
    """Also on a record no verify ever stamped."""
    record = _record(claims=["!src/settings.toml"])
    assert record.last_verified_at is None
    anchor = ClaimAnchor(root=str(checkout), rule="home_checkout")
    hit = _build_hit(record, 1.0, [], query_unique=1, anchor=anchor)
    assert [Path(p).name for p in hit.path_drift_present_but_attested_absent] == [
        "settings.toml"
    ]


def test_absent_paths_joins_the_claims_to_the_attested_ones() -> None:
    attested = _record(verified_absent_paths=["src/a.py,"])
    assert absent_paths(attested) == ("src/a.py,",)
    both = _record(
        verified_absent_paths=["src/a.py,"], claims=["!src/b, c.py", "src/d.py", "!"]
    )
    assert absent_paths(both) == ("src/a.py", "src/b, c.py")
