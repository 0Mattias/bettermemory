"""What a checked memory reads after its files changed, through the tools.

Each case runs the real server in a real repository: a memory is written,
checked with `memory_update(id, verified=True)`, the repository moves on, and
`memory_show` answers. A memory that went false must ask for a check, and one
that stayed true must not.
"""

from __future__ import annotations

import asyncio
import shutil
import subprocess
from pathlib import Path
from typing import Any

import pytest

from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.identity import ENV_HARNESS_SESSION
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store

from ._mcp import call_tool

pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")

FRESH = "fresh"
RECOMMENDED = "spot_check_recommended"


class Shop:
    """One repository, and a session's server standing in it."""

    def __init__(self, root: Path, store: Store, chdir: Any) -> None:
        self.root = root
        self.chdir = chdir
        self.store = store
        root.mkdir()
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.com")
        self.git("config", "protocol.file.allow", "always")
        self.stand(root)

    def stand(self, folder: Path) -> None:
        self.chdir(folder)
        self.server = build_server(
            config=Config(storage=StorageConfig(directory=str(self.store.path.parent))),
            store=self.store,
            state=SessionState(session_id=f"in-{folder.name}"),
            recorder=Recorder(store=self.store, session_id=f"in-{folder.name}"),
        )

    def git(self, *args: str, at: Path | None = None, ok: bool = True) -> str:
        done = subprocess.run(
            ["git", *args], cwd=at or self.root, capture_output=True, text=True
        )
        assert done.returncode == 0 or not ok, done.stderr
        return done.stdout.strip()

    def put(self, files: dict[str, str]) -> None:
        for name, text in files.items():
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")

    def commit(self, files: dict[str, str] | None = None, says: str = "work") -> None:
        self.put(files or {})
        self.git("add", "-A")
        self.git("commit", "-q", "-m", says)

    def call(self, tool: str, **arguments: Any) -> dict[str, Any]:
        reply = asyncio.run(call_tool(self.server, tool, arguments))
        assert isinstance(reply, dict)
        return reply

    def write(self, text: str, *claims: str) -> str:
        more: dict[str, Any] = {"claims": list(claims)} if claims else {}
        reply = self.call(
            "memory_write", content=text, scopes=["projects:shop"], force=True, **more
        )
        assert reply["status"] == "committed", reply
        return str(reply["id"])

    def check(self, id: str) -> dict[str, Any]:
        return self.call("memory_update", id=id, verified=True)

    def checked(self, text: str, *claims: str) -> str:
        id = self.write(text, *claims)
        self.check(id)
        return id

    def verdict(self, id: str) -> str:
        return str(self.call("memory_show", id=id)["staleness_verdict"])


@pytest.fixture
def shop(tmp_path: Path, store: Store, monkeypatch: pytest.MonkeyPatch) -> Shop:
    config = tmp_path / "gitconfig"
    config.write_text(
        "[user]\n\tname = Test\n\temail = test@example.com\n"
        "[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n"
        '[protocol "file"]\n\tallow = always\n'
    )
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(config))
    monkeypatch.setenv("GIT_CONFIG_NOSYSTEM", "1")
    monkeypatch.delenv(ENV_HARNESS_SESSION, raising=False)
    return Shop(tmp_path / "shop", store, monkeypatch.chdir)


# ---------------------------------------------------------------------------
# A path claimed alone (verify-1)
# ---------------------------------------------------------------------------


def test_a_file_claimed_by_its_path_alone_is_watched_as_a_cited_one(
    shop: Shop,
) -> None:
    """The refusal of a name outside Python says to claim the path alone."""
    shop.commit({"cart.ts": "export const TTL = 48\n", "README.md": "shop\n"})
    text = "Carts expire after 48 hours, see cart.ts."
    with pytest.raises(Exception, match=r"claim the path alone \(`cart.ts`\)"):
        shop.write(text, "cart.ts::TTL=48")
    id = shop.checked(text, "cart.ts")
    shop.commit({"README.md": "the shop\n"})
    assert shop.verdict(id) == FRESH
    shop.commit({"cart.ts": "export const TTL = 6\n"})
    assert shop.verdict(id) == RECOMMENDED
    shop.check(id)
    assert shop.verdict(id) == FRESH


def test_a_path_claim_beside_a_name_leaves_the_names_narrowing(shop: Shop) -> None:
    shop.commit({"cart.py": "TTL = 48\n\n\ndef total():\n    return 1\n"})
    id = shop.checked("Carts live 48 hours, cart.py.", "cart.py", "cart.py::TTL=48")
    shop.commit({"cart.py": "TTL = 48\n\n\ndef total():\n    return 2\n"})
    assert shop.verdict(id) == FRESH
    shop.commit({"cart.py": "TTL = 6\n\n\ndef total():\n    return 2\n"})
    assert shop.verdict(id) == RECOMMENDED
