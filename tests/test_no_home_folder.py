"""A process with no home folder: ``HOME`` unset and an account the
password file does not name, as in a container started under a bare user
id. Whatever only compares a path with the home does without it."""

from __future__ import annotations

import os
import sys
from pathlib import Path

import pytest

from bettermemory import _paths, recall_brief, scope_match
from bettermemory._paths import PathRefusedError
from bettermemory.config import Config, StorageConfig
from bettermemory.location import resolve_caller

from ._review_rows import Harness, set_tau
from .test_membership_security import checkout, neutral_git

pytestmark = pytest.mark.skipif(
    sys.platform == "win32", reason="the password file is POSIX only"
)


def _homeless(monkeypatch: pytest.MonkeyPatch) -> None:
    import pwd

    def unknown(*_: object) -> object:
        raise KeyError("no such account")

    monkeypatch.delenv("HOME", raising=False)
    monkeypatch.setattr(pwd, "getpwuid", unknown)
    monkeypatch.setattr(pwd, "getpwnam", unknown)


def test_a_save_and_a_search_work_with_no_home(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    neutral_git(tmp_path, monkeypatch)
    set_tau(monkeypatch)
    monkeypatch.chdir(checkout(tmp_path / "service"))
    h = Harness(tmp_path / "store", monkeypatch)
    _homeless(monkeypatch)

    async def run() -> None:
        first = await h.write("The queue listens on port 5555.", scopes=["projects:q"])
        assert first["status"] == "committed", first
        # The project's root is known from the first save now.
        second = await h.write("Its worker reads its settings once at the start.")
        assert second["status"] == "committed", second
        from ._mcp import call_tool

        found = await call_tool(h.server, "memory_search", {"query": "queue port"})
        assert [hit["id"] for hit in found["result"]] == [first["id"]], found

    import asyncio

    asyncio.run(run())
    assert resolve_caller(h.store, h.config, str(tmp_path)) is not None


def test_no_path_is_the_home_where_none_is_known(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    _homeless(monkeypatch)
    assert _paths.home_folder() is None
    assert scope_match._home_alias("/work/app") is None
    assert recall_brief._home_as_tilde(Path("/work/app")) == "/work/app"


def test_a_store_with_no_place_says_what_to_set(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("BETTERMEMORY_DIR", raising=False)
    _homeless(monkeypatch)
    for storage in (
        StorageConfig(),
        StorageConfig(cwd_store=False),
        StorageConfig(directory="~/memories"),
    ):
        with pytest.raises(PathRefusedError, match="set HOME"):
            Config(storage=storage).resolved_directory(tmp_path)


def test_a_home_set_to_nothing_is_the_accounts_home(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from bettermemory import _entry, cli

    seen: list[Path] = []
    monkeypatch.setattr(cli, "main", lambda: seen.append(Path.home()))
    monkeypatch.setattr(sys, "argv", ["bettermemory", "status"])
    monkeypatch.setenv("HOME", "")
    _entry.main()
    import pwd

    assert seen == [Path(pwd.getpwuid(os.getuid()).pw_dir)]
