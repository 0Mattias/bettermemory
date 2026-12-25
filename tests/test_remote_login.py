"""The login in a git remote's address stays in the repository's own config.

`git clone https://user:token@host/owner/name` keeps the token in the
remote. The origin is stored with every memory, shown to the model, logged
and synced, so it carries the address without it (`origin.without_login`).
A file an earlier build wrote may still hold one: whatever reads it leaves
it out.
"""

from __future__ import annotations

import json
import subprocess
import sys
import time
from pathlib import Path

import pytest

from bettermemory.cli import main
from bettermemory.config import Config, StorageConfig
from bettermemory.events import iter_all_events
from bettermemory.origin import Origin, capture, repos_match, without_login
from bettermemory.server import build_server
from bettermemory.store import Store

from ._mcp import call_tool

LOGIN = "made-up-login-7f3a"
REMOTE = f"https://ci-bot:{LOGIN}@git.example.com/acme/widget.git"
CLEAN = "https://git.example.com/acme/widget.git"


def _files_with(root: Path, text: str) -> list[str]:
    files = (p for p in root.rglob("*") if p.is_file())
    return [str(p) for p in files if text.encode() in p.read_bytes()]


@pytest.fixture
def checkout(tmp_path: Path) -> Path:
    path = tmp_path / "widget"
    path.mkdir()
    for args in (["init", "-q"], ["remote", "add", "origin", REMOTE]):
        subprocess.run(["git", *args], cwd=path, check=True, capture_output=True)
    return path


@pytest.fixture
def store_dir(tmp_path: Path) -> Path:
    return tmp_path / "store"


def _printed(
    argv: list[str], monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> str:
    monkeypatch.setattr(sys, "argv", ["bettermemory", *argv])
    try:
        main()
    except SystemExit as done:
        assert not done.code
    out = capsys.readouterr()
    return out.out + out.err


async def test_nothing_written_in_a_clone_with_a_login_holds_it(
    checkout: Path,
    store_dir: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """The memory, the episode, the index and the event log, and what the
    model and the session's opening text are shown."""
    monkeypatch.chdir(checkout)
    # Another test module leaves its own stand-in here.
    monkeypatch.setattr("bettermemory._handlers.capture_origin", capture)
    config = Config(storage=StorageConfig(directory=str(store_dir)))
    server = build_server(config=config)
    args = {"content": "The widget icons live in one sprite sheet.", "scopes": ["ui"]}
    done = await call_tool(server, "memory_write", args)
    assert done["status"] == "committed", done
    shown = await call_tool(server, "memory_show", {"id": done["id"]})
    assert shown["origin"]["repo"] == CLEAN
    found = await call_tool(server, "memory_search", {"query": "sprite sheet"})
    assert LOGIN not in json.dumps(found) and done["id"] in json.dumps(found)
    await call_tool(server, "episode_write", {"body": "tried the sprite build"})
    assert _files_with(store_dir, CLEAN)
    assert any(CLEAN in json.dumps(e) for e in iter_all_events(store_dir))
    assert _files_with(store_dir, LOGIN) == []

    monkeypatch.setenv("BETTERMEMORY_DIR", str(store_dir))
    opening = _printed(["session-start"], monkeypatch, capsys)
    assert CLEAN in opening and LOGIN not in opening


def test_every_spelling_of_the_remote_is_kept_without_its_login(checkout: Path) -> None:
    other = f"https://{LOGIN}@mirror.example.com/acme/widget.git"
    subprocess.run(
        ["git", "remote", "set-url", "--add", "origin", other], cwd=checkout, check=True
    )
    origin = capture(checkout)
    assert origin.repo == CLEAN
    assert origin._repo_url_alternates == (
        "https://mirror.example.com/acme/widget.git",
    )
    assert repos_match("https://mirror.example.com/acme/widget.git", origin.repo)


def test_a_file_from_before_is_read_and_saved_without_the_login(
    checkout: Path,
    store_dir: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """An earlier build stored the remote as git gave it. The file is left
    as it is until something saves the memory again."""
    store = Store(store_dir)
    here = capture(checkout)
    written = store.write(content="alpha", scopes=["ui"], origin=here)
    (path,) = store_dir.glob("*.md")
    before = path.read_text(encoding="utf-8").replace(CLEAN, REMOTE)
    path.write_text(before, encoding="utf-8")
    assert LOGIN in before

    read = Store(store_dir).load_one(written.id)
    assert read.origin is not None and read.origin.repo == CLEAN
    assert repos_match(read.origin.repo, here.repo)
    monkeypatch.setenv("BETTERMEMORY_DIR", str(store_dir))
    exported = _printed(["export"], monkeypatch, capsys)
    assert CLEAN in exported and LOGIN not in exported
    assert path.read_text(encoding="utf-8") == before

    Store(store_dir).update(read.model_copy(update={"body": "alpha, reworded\n"}))
    assert LOGIN not in path.read_text(encoding="utf-8")


def test_a_removed_and_a_restored_file_drop_the_login(store_dir: Path) -> None:
    """Both are saved again from the file's own frontmatter."""
    store = Store(store_dir)
    written = store.write(content="alpha", scopes=["ui"], origin=Origin(repo=CLEAN))

    def put_back(path: Path) -> None:
        text = path.read_text(encoding="utf-8").replace(CLEAN, REMOTE)
        path.write_text(text, encoding="utf-8")
        assert LOGIN in text

    put_back(next(store_dir.glob("*.md")))
    removed = store.tombstone(written.id, reason="done")
    assert CLEAN in removed.read_text(encoding="utf-8")
    assert LOGIN not in removed.read_text(encoding="utf-8")
    put_back(removed)
    store.rename_scope("ui", "web")
    assert LOGIN not in removed.read_text(encoding="utf-8")
    put_back(removed)
    store.restore(written.id)
    (active,) = store_dir.glob("*.md")
    assert LOGIN not in active.read_text(encoding="utf-8")


def test_an_earlier_spelling_belongs_to_the_same_project(checkout: Path) -> None:
    here = capture(checkout).repo
    assert repos_match(REMOTE, here)
    assert not repos_match(REMOTE.replace("widget", "gadget"), here)
    # An address the parser declines is compared whole.
    assert repos_match(f"https://{LOGIN}@git.example.com", "https://git.example.com")


@pytest.mark.parametrize(
    ("given", "kept"),
    [
        (REMOTE, CLEAN),
        (f"https://{LOGIN}@host/a/b", "https://host/a/b"),
        (f"HTTP://u:p@{LOGIN}@host:8443/a/b", "HTTP://host:8443/a/b"),
        (f"ssh://git:{LOGIN}@host:22/a/b", "ssh://git@host:22/a/b"),
        ("ssh://git@host/a/b", "ssh://git@host/a/b"),
        ("git@host:a/b.git", "git@host:a/b.git"),
        ("https://host/@scope/pkg?mail=a@b", "https://host/@scope/pkg?mail=a@b"),
        ("/srv/a:b@c/repo", "/srv/a:b@c/repo"),
    ],
)
def test_only_the_login_of_an_address_goes(given: str, kept: str) -> None:
    assert without_login(given) == kept
    assert Origin(repo=given).repo == kept


def test_a_long_text_costs_its_length() -> None:
    text = "a." * 100_000 + " https://" + LOGIN + "@host/a/b"
    started = time.perf_counter()
    assert without_login(text).endswith(" https://host/a/b")
    assert time.perf_counter() - started < 5.0
