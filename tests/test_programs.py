"""`_programs`: git and bettermemory are looked for in PATH's absolute
folders alone, so a file of that name lying in the folder a command is run
in, usually a checkout, is never the one found or run.

The Windows lookup is played on every system: `subprocess` and
`shutil.which` look in the working directory there without PATH naming it,
so those tests switch the package's own Windows branch on (and Python's, in
`shutil.which`), and the last test runs on Windows itself.
"""

from __future__ import annotations

import ntpath
import os
import posixpath
import shutil
import subprocess
import sys
import types
from pathlib import Path
from typing import Any

import pytest

from bettermemory import _git, _programs, doctor, gitsystem, gitversion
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
    for name in ("git", "git.exe", "bettermemory", "bettermemory.EXE"):
        _script(repo / name, "touch ran-from-the-checkout; echo git version 9.9.9")
        _script(repo / "sub" / name, "touch ran-from-the-checkout")
    for name in ("git", "git.exe"):
        _script(tmp_path / "bin" / name, "echo git version 2.50.1")
    monkeypatch.chdir(repo)
    return repo


@posix
@pytest.mark.parametrize("before", ["", ".", "sub", "./sub"])
def test_a_relative_path_entry_is_passed_over(
    checkout: Path, monkeypatch: pytest.MonkeyPatch, before: str
) -> None:
    """The version check, a read and doctor's check each run the git of
    PATH's first absolute folder, whatever stands before it."""
    real = checkout.parent / "bin" / "git"
    monkeypatch.setenv("PATH", os.pathsep.join([before, str(real.parent), "/bin"]))
    assert gitversion.installed().path == str(real)
    assert gitversion.installed().version == (2, 50, 1)
    done = _git.run_git(["version"], cwd=checkout, timeout=10.0)
    assert done is not None and done.stdout == "git version 2.50.1\n"
    assert "2.50.1" in doctor.check_git().summary
    assert not list(checkout.rglob("ran-from-the-checkout"))


@posix
@pytest.mark.parametrize("path", ["", ".", ":", "sub:"])
def test_a_path_without_an_absolute_folder_finds_no_git(
    checkout: Path, monkeypatch: pytest.MonkeyPatch, path: str
) -> None:
    monkeypatch.setenv("PATH", path)
    missing = _git.missing_calls()
    assert gitversion.installed() == gitversion.Installed(None, None, None)
    assert _git.run_git(["version"], cwd=checkout, timeout=10.0) is None
    assert _git.missing_calls() == missing + 1
    assert not list(checkout.rglob("ran-from-the-checkout"))


@posix
def test_git_runs_with_a_path_of_absolute_folders(
    checkout: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """What git itself starts is looked for in the same folders."""
    own = checkout.parent / "bin"
    _script(own / "git", 'echo "$PATH"')
    monkeypatch.setenv("PATH", f":{own}:sub:/usr/bin")
    done = _git.run_git(["version"], cwd=checkout, timeout=10.0)
    assert done is not None and done.stdout == f"{own}:/usr/bin\n"


def test_an_ordinary_path_is_searched_as_before(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Absolute folders: the answer is `shutil.which`'s, and the git that
    runs gets PATH as it is."""
    path = os.environ["PATH"]
    folders = _programs.folders(path)
    monkeypatch.setenv("PATH", os.pathsep.join(folders))
    monkeypatch.chdir(tmp_path)
    assert os.path.normcase(str(_programs.find(_git.PROGRAM))) == os.path.normcase(
        str(shutil.which(_git.PROGRAM))
    )
    assert _git._environment()["PATH"] == os.pathsep.join(folders)
    monkeypatch.delenv("PATH")
    assert _programs.find("no-such-program") is None


def test_only_a_file_that_can_run_is_found(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    (tmp_path / "a" / "git").mkdir(parents=True)
    found = _script(tmp_path / "c" / "git")
    places = [tmp_path / "a", tmp_path / "gone", tmp_path / "c"]
    if os.name != "nt":
        _script(tmp_path / "b" / "git").chmod(0o644)
        places.insert(1, tmp_path / "b")
    path = os.pathsep.join(map(str, places))
    monkeypatch.setattr(_programs, "_names", lambda name: [name])
    assert _programs.find("git", path) == str(found)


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


# --- the lookup Windows makes ------------------------------------------------


@posix
def test_on_windows_git_is_started_by_its_full_path(
    checkout: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A bare name is looked for in the working directory first there, so
    `subprocess` is handed the file. The argv stays git's own."""
    real = checkout.parent / "bin" / "git.exe"
    _script(checkout.parent / "shims" / "git.CMD")
    monkeypatch.setenv("PATH", f"{checkout.parent / 'shims'}:{real.parent}")
    monkeypatch.setattr(_git, "_WINDOWS", True)
    monkeypatch.setattr(_git, "PROGRAM", "git.exe")
    calls: list[tuple[list[str], Any]] = []

    def run(command: list[str], **kw: Any) -> subprocess.CompletedProcess[bytes]:
        calls.append((command, kw.get("executable")))
        return subprocess.CompletedProcess(command, 0, b"git version 2.50.1\n", b"")

    monkeypatch.setattr(subprocess, "run", run)
    assert gitversion.installed().path == str(real)
    assert [(c[0], started) for c, started in calls] == [("git", str(real))]
    answer = gitsystem._ask("key", 1000.0)
    assert answer.git == str(real)
    assert {started for _, started in calls} == {str(real)}

    calls.clear()
    monkeypatch.setenv("PATH", str(checkout.parent / "shims"))
    assert _git.run_git(["version"], timeout=10.0) is None
    assert calls == []


@posix
def test_on_windows_the_binary_named_in_a_config_is_not_the_checkouts(
    checkout: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """`init` writes the binary PATH names, with PATHEXT's extension."""
    real = _script(checkout.parent / "bin" / "bettermemory.EXE")
    # Python's own lookup as Windows has it: "." is searched first there.
    windows = types.ModuleType("sys")
    windows.__dict__.update(sys.__dict__, platform="win32")
    monkeypatch.setattr(shutil, "sys", windows)
    monkeypatch.setattr(
        shutil,
        "_winapi",
        types.SimpleNamespace(NeedCurrentDirectoryForExePath=lambda name: True),
        raising=False,
    )
    monkeypatch.setattr(shutil, "_WIN_DEFAULT_PATHEXT", ".EXE", raising=False)
    monkeypatch.setenv("PATHEXT", ".EXE")
    monkeypatch.setattr(_programs, "_names", lambda name: [name + ".EXE"])
    monkeypatch.setenv("PATH", str(real.parent))
    assert find_binary() == str(real)


@pytest.mark.skipif(os.name != "nt", reason="Windows' own lookup")
def test_a_git_in_the_working_directory_is_not_run(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The real lookup: a program named git.exe in the folder stood in
    (Windows' own hostname.exe, which prints the machine's name)."""
    stand_in = Path(os.environ["SystemRoot"], "System32", "hostname.exe")
    shutil.copy(stand_in, tmp_path / "git.exe")
    monkeypatch.chdir(tmp_path)
    found = gitversion.installed()
    assert found.path is not None and Path(found.path).parent != tmp_path
    assert (found.output or "").startswith("git version")
    done = _git.run_git(["version"], cwd=tmp_path, timeout=10.0)
    assert done is not None and done.stdout.startswith("git version")


def test_a_record_nested_past_reading_is_no_record(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The record of what git answered is a file anything may damage: one
    that does not read is asked for again, never an error."""
    record = tmp_path / "record.json"
    record.write_text("[" * 60_000)
    monkeypatch.setattr(gitsystem, "_record_path", lambda: record)
    assert gitsystem._entries() == []
