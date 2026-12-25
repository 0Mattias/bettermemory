"""The login in a git remote's address stays in the repository's own config.

`git clone https://user:token@host/owner/name` keeps the token in the
remote. The origin is stored with every memory, shown to the model and
exported, so it carries the address without it (`origin_remote.without_login`).
A row an earlier build wrote may still hold one: whatever reads it out of
the store leaves it out.
"""

from __future__ import annotations

import io
import json
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

import pytest

from bettermemory.audit_export import export as export_log
from bettermemory.cli import main
from bettermemory.config import Config, StorageConfig
from bettermemory.mirror import write_mirror as export_mirror
from bettermemory.origin import Origin, capture, repos_match
from bettermemory.origin_remote import without_login
from bettermemory.server import build_server
from bettermemory.store import Store
from bettermemory.v8 import parse_memory_file

from ._mcp import call_tool

LOGIN = "made-up-login-7f3a"
REMOTE = f"https://ci-bot:{LOGIN}@git.example.com/acme/widget.git"
CLEAN = "https://git.example.com/acme/widget.git"


def _files_with(root: Path, text: str) -> list[str]:
    files = (p for p in root.rglob("*") if p.is_file())
    return [str(p) for p in files if text.encode() in p.read_bytes()]


def _exported(store: Store, **options: Any) -> str:
    out = io.StringIO()
    export_log(store, out.write, **options)
    return out.getvalue()


@pytest.fixture
def checkout(tmp_path: Path) -> Path:
    path = tmp_path / "widget"
    path.mkdir()
    for args in (["init", "-q"], ["remote", "add", "origin", REMOTE]):
        subprocess.run(["git", *args], cwd=path, check=True, capture_output=True)
    return path


async def test_a_memory_written_in_a_clone_with_a_login_does_not_hold_it(
    checkout: Path, store: Store, memory_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(checkout)
    config = Config(storage=StorageConfig(directory=str(memory_dir)))
    server = build_server(config=config, store=store)
    args = {"content": "The widget icons live in one sprite sheet.", "scopes": ["ui"]}
    done = await call_tool(server, "memory_write", args)
    assert done["status"] == "committed", done
    shown = await call_tool(server, "memory_show", {"id": done["id"]})
    assert shown["origin"]["repo"] == CLEAN
    assert _files_with(memory_dir, LOGIN) == []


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


def test_an_earlier_row_is_read_and_exported_without_the_login(
    store: Store,
    memory_dir: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """An earlier build stored the remote as git gave it."""
    origin = Origin(cwd="/w", worktree_root="/w", repo=REMOTE)
    old = store.write(content="alpha", scopes=["ui"], origin=origin)
    dead = store.write(content="beta", scopes=["ui"], origin=origin)
    store.tombstone(dead.id, reason="done")
    assert _files_with(memory_dir, LOGIN)

    read = store.get_memory(old.id)
    assert read.origin is not None
    assert read.origin.repo == CLEAN
    exported = _exported(store)
    assert LOGIN not in exported and CLEAN in exported
    # What the log holds is what `--include-bodies` prints, and what the
    # chain and the fold are checked against.
    assert LOGIN in _exported(store, include_bodies=True)
    assert store.log_verify()["status"] == "ok"

    mirror = tmp_path / "mirror"
    export_mirror(store, mirror)
    assert _files_with(mirror, "beta") and _files_with(mirror, LOGIN) == []

    monkeypatch.setenv("BETTERMEMORY_DIR", str(memory_dir))
    monkeypatch.setattr(sys, "argv", ["bettermemory", "export"])
    main()
    printed = capsys.readouterr().out
    assert LOGIN not in printed and printed.count(CLEAN) == 2


def test_an_earlier_row_belongs_to_the_same_project(checkout: Path) -> None:
    here = capture(checkout).repo
    assert repos_match(REMOTE, here)
    assert not repos_match(REMOTE.replace("widget", "gadget"), here)
    # An address the parser declines is compared whole.
    assert repos_match(f"https://{LOGIN}@git.example.com", "https://git.example.com")


def test_an_older_file_is_read_without_the_login(tmp_path: Path) -> None:
    source = Store(tmp_path / "source")
    origin = Origin(cwd="/w", repo=REMOTE)
    source.write(content="alpha", scopes=["ui"], origin=origin)
    export_mirror(source, tmp_path / "files")
    (path,) = (tmp_path / "files").rglob("*.md")
    path.write_text(path.read_text().replace(CLEAN, REMOTE))
    read = parse_memory_file(path)
    assert read.origin is not None and read.origin.repo == CLEAN


@pytest.mark.parametrize(
    ("given", "kept"),
    [
        (REMOTE, CLEAN),
        (f"https://{LOGIN}@host/a/b", "https://host/a/b"),
        (f"HTTP://u:p@{LOGIN}@host:8443/a/b", "HTTP://host:8443/a/b"),
        (f"ssh://git:{LOGIN}@host:22/a/b", "ssh://git@host:22/a/b"),
        (json.dumps({"repo": REMOTE}), json.dumps({"repo": CLEAN})),
        ("ssh://git@host/a/b", "ssh://git@host/a/b"),
        ("git@host:a/b.git", "git@host:a/b.git"),
        ("https://host/@scope/pkg?mail=a@b", "https://host/@scope/pkg?mail=a@b"),
        ("/srv/a:b@c/repo", "/srv/a:b@c/repo"),
    ],
)
def test_only_the_login_of_an_address_goes(given: str, kept: str) -> None:
    assert without_login(given) == kept


def test_a_long_text_costs_its_length() -> None:
    text = "a." * 100_000 + " https://" + LOGIN + "@host/a/b"
    started = time.perf_counter()
    assert without_login(text).endswith(" https://host/a/b")
    assert time.perf_counter() - started < 5.0
