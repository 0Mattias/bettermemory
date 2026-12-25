"""`_programs`: git and bettermemory are looked for in PATH's absolute
folders alone, so a file of that name lying in the folder a command is run
in, usually a checkout, is never the one found or run.

Windows looks in the working directory without PATH naming it. The package's
own Windows branch is switched on here to play that on every system, and the
last test asks Windows itself.
"""

from __future__ import annotations

import ntpath
import os
import posixpath
import shutil
import subprocess
from pathlib import Path
from typing import Any

import pytest

from bettermemory import _programs, origin, provenance, sync
from bettermemory.doctor import _check_binary_on_path
from bettermemory.init import find_binary

posix = pytest.mark.skipif(os.name == "nt", reason="the fakes are shell scripts")


def _script(path: Path, body: str = "") -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
    path.chmod(0o755)
    return path


@pytest.fixture
def checkout(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A folder that holds programs of its own, stood in, and a folder with
    the user's git beside it."""
    repo = tmp_path / "repo"
    for name in ("git", "git.exe", "bettermemory"):
        for folder in (repo, repo / "sub"):
            _script(folder / name, f"touch '{repo}/ran-from-the-checkout'")
    for name in ("git", "git.exe"):
        _script(tmp_path / "bin" / name, "echo the users git")
    monkeypatch.chdir(repo)
    return repo


@posix
@pytest.mark.parametrize("before", ["", ".", "sub", "./sub"])
def test_a_relative_path_entry_is_passed_over(
    checkout: Path, monkeypatch: pytest.MonkeyPatch, before: str
) -> None:
    """Every place that starts git takes PATH's first absolute folder's."""
    real = checkout.parent / "bin" / "git"
    monkeypatch.setenv("PATH", os.pathsep.join([before, str(real.parent), "/bin"]))
    done = origin._git_result(checkout, "version", timeout=10.0)
    assert done is not None and done.stdout == "the users git\n"
    assert sync._require_git() == str(real)
    assert sync._run_git(checkout, ["version"]).stdout == "the users git\n"
    monkeypatch.setattr(provenance, "is_sync_repo", lambda _root: True)
    assert provenance._tracked_files(checkout)[1] is False
    assert not (checkout / "ran-from-the-checkout").exists()


@posix
@pytest.mark.parametrize("path", ["", ".", ":", "sub:"])
def test_a_path_without_an_absolute_folder_finds_no_git(
    checkout: Path, monkeypatch: pytest.MonkeyPatch, path: str
) -> None:
    monkeypatch.setenv("PATH", path)
    assert origin._git_result(checkout, "version", timeout=10.0) is None
    assert origin.capture(checkout).git_indeterminate is True
    with pytest.raises(sync.SyncError, match="not found on PATH"):
        sync._run_git(checkout, ["version"])
    assert not (checkout / "ran-from-the-checkout").exists()


@posix
def test_git_runs_with_a_path_of_absolute_folders(
    checkout: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """What git itself starts is looked for in the same folders."""
    own = checkout.parent / "bin"
    _script(own / "git", 'echo "$PATH"')
    monkeypatch.setenv("PATH", f":{own}:sub:/usr/bin")
    done = origin._git_result(checkout, "version", timeout=10.0)
    assert done is not None and done.stdout == f"{own}:/usr/bin\n"
    assert sync._run_git(checkout, ["version"]).stdout == f"{own}:/usr/bin\n"


def test_an_ordinary_path_is_searched_as_before(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    folders = _programs.folders(os.environ["PATH"])
    monkeypatch.setenv("PATH", os.pathsep.join(folders))
    monkeypatch.chdir(tmp_path)
    for name in ("git", "no-such-program"):
        found, before = _programs.find(name), shutil.which(name)
        assert os.path.normcase(str(found)) == os.path.normcase(str(before))


def test_only_a_file_that_can_run_is_found(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    (tmp_path / "a" / "git").mkdir(parents=True)
    found = _script(tmp_path / "c" / "git")
    places = [tmp_path / "a", tmp_path / "gone", tmp_path / "c"]
    if os.name != "nt":
        _script(tmp_path / "b" / "git").chmod(0o644)
        places.insert(1, tmp_path / "b")
    monkeypatch.setattr(_programs, "_names", lambda name: [name])
    assert _programs.find("git", os.pathsep.join(map(str, places))) == str(found)


@pytest.mark.parametrize(
    ("path", "windows", "posix"),
    [
        ("C:\\Git\\cmd", True, False),
        ("C:/Git/cmd", True, False),
        ("\\\\server\\share\\bin", True, False),
        ("\\bin", False, False),
        ("C:bin", False, False),
        ("/bin", False, True),
        (".", False, False),
        ("", False, False),
        ("bin", False, False),
        ("~/bin", False, False),
    ],
)
def test_what_counts_as_an_absolute_folder(
    path: str, windows: bool, posix: bool
) -> None:
    assert _programs.absolute(path, ntpath) is windows
    assert _programs.absolute(path, posixpath) is posix


@posix
def test_a_config_names_no_bettermemory_of_the_checkout(
    checkout: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`init` writes the binary PATH's absolute folders hold, and doctor
    reports that one. With none there, init names the program that runs."""
    real = _script(checkout.parent / "bin" / "bettermemory")
    monkeypatch.setenv("PATH", os.pathsep.join(["", ".", "sub", str(real.parent)]))
    assert find_binary() == str(real)
    assert _check_binary_on_path().details["path"] == str(real)

    monkeypatch.setenv("PATH", ".")
    monkeypatch.setattr("bettermemory.init.sys.argv", ["bettermemory"])
    assert find_binary() == "bettermemory"
    assert _check_binary_on_path().status != "ok"


# --- the lookup Windows makes ------------------------------------------------


@posix
def test_on_windows_git_is_started_by_its_full_path(
    checkout: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A bare name is looked for in the working directory first there, so
    `subprocess` is handed the file. The argv stays git's own."""
    real = checkout.parent / "bin" / "git.exe"
    shims = _script(checkout.parent / "shims" / "git.CMD").parent
    monkeypatch.setenv("PATH", f"{shims}:{real.parent}")
    monkeypatch.setattr(origin, "_WINDOWS", True)
    monkeypatch.setattr(origin, "_GIT", "git.exe")
    calls: list[tuple[str, Any]] = []

    def run(command: list[str], **kw: Any) -> subprocess.CompletedProcess[str]:
        calls.append((command[0], kw.get("executable")))
        return subprocess.CompletedProcess(command, 0, "", "")

    monkeypatch.setattr(subprocess, "run", run)
    assert origin._git_result(checkout, "version") is not None
    assert calls == [("git", str(real))]

    monkeypatch.setenv("PATH", str(shims))
    assert origin._git_result(checkout, "version") is None
    assert len(calls) == 1


@pytest.mark.skipif(os.name != "nt", reason="Windows' own lookup")
def test_a_git_in_the_working_directory_is_not_run(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The real lookup: Windows' own hostname.exe stands in for git."""
    stand_in = tmp_path / "git.exe"
    shutil.copy(Path(os.environ["SystemRoot"], "System32", "hostname.exe"), stand_in)
    monkeypatch.chdir(tmp_path)
    done = origin._git_result(tmp_path, "version", timeout=30.0)
    assert done is not None and done.stdout.startswith("git version")
    assert Path(sync._require_git()).parent != tmp_path
    assert sync._run_git(tmp_path, ["version"]).stdout.startswith("git version")
