"""Where `memory_show` counts the commits since a record was checked: a
record with no home row has no commit leg, and one read from a linked
worktree is counted in the caller's checkout.

The repository is built with git under ``tmp_path`` with a neutral
configuration, as tests/test_membership_anchoring.py builds its own.
"""

from __future__ import annotations

import os
import shutil
import subprocess
from collections.abc import Sequence
from pathlib import Path
from types import SimpleNamespace
from typing import Any, cast

import pytest

from bettermemory import location, verify_anchoring
from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.machine import MachineIdentity, open_machine
from bettermemory.membership import Home, Membership
from bettermemory.origin import Origin
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store
from bettermemory.verify_anchoring import Anchoring

from ._mcp import call_tool
from .conftest import set_git_discovery_ceiling

pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")

_REMOTE = "git@github.com:example/health-anchoring.git"


@pytest.fixture(autouse=True)
def neutral_git(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """No user or system git configuration, a fixed author and committer,
    no inherited repository variables, no workspace declaration."""
    config = tmp_path / "gitconfig"
    config.write_text("[gc]\n\tauto = 0\n[maintenance]\n\tauto = false\n")
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(config))
    monkeypatch.setenv("GIT_CONFIG_NOSYSTEM", "1")
    for name in (
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_INDEX_FILE",
        "BETTERMEMORY_WORKSPACE",
    ):
        monkeypatch.delenv(name, raising=False)
    for role in ("AUTHOR", "COMMITTER"):
        monkeypatch.setenv(f"GIT_{role}_NAME", "Fixture")
        monkeypatch.setenv(f"GIT_{role}_EMAIL", "fixture@example.invalid")
        monkeypatch.setenv(f"GIT_{role}_DATE", "@1000000000 +0000")
    set_git_discovery_ceiling(tmp_path, monkeypatch)


@pytest.fixture
def this_machine(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> MachineIdentity:
    """The process's machine, read from fixed facts under the test's own
    directory, not from the host."""
    identity = open_machine(
        tmp_path / "machine", hardware=lambda: None, hostname=lambda: "fixture-host"
    )
    monkeypatch.setattr(location, "process_machine", lambda: identity)
    return identity


def _git(cwd: Path, *args: str) -> str:
    done = subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True)
    assert done.returncode == 0, done.stderr
    return done.stdout.strip()


def _repo(path: Path) -> Path:
    """A repository with one commit holding ``src/a.py`` and ``src/b.py``."""
    (path / "src").mkdir(parents=True)
    _git(path, "init", "-q", "-b", "main")
    (path / "README.md").write_text(f"{path.name} {os.urandom(6).hex()}\n")
    for name in ("a.py", "b.py"):
        (path / "src" / name).write_text(f"# {name}\n")
    _git(path, "add", "-A")
    _git(path, "commit", "-q", "-m", "files")
    return path


def _change(repo: Path, name: str) -> None:
    with (repo / "src" / name).open("a") as handle:
        handle.write("changed = True\n")
    _git(repo, "add", "-A")
    _git(repo, "commit", "-q", "-m", f"change {name}")


def _stand_at(cwd: Path, monkeypatch: pytest.MonkeyPatch, branch: str = "main") -> None:
    """Every handler's origin capture names `cwd` as the caller's."""
    import bettermemory._handlers as handlers_module

    origin = Origin(cwd=str(cwd), repo=_REMOTE, branch=branch, worktree_root=str(cwd))

    def fake_capture(cwd: Path | None = None) -> Origin:
        return origin

    monkeypatch.setattr(handlers_module, "capture_origin", fake_capture)


def _server_at(
    store: Store, memory_dir: Path, cwd: Path, monkeypatch: pytest.MonkeyPatch
) -> Any:
    """A server whose caller stands in `cwd`."""
    state = SessionState()
    server = build_server(
        config=Config(storage=StorageConfig(directory=str(memory_dir))),
        store=store,
        state=state,
        recorder=Recorder(store=store, session_id=state.session_id),
    )
    _stand_at(cwd, monkeypatch)
    return server


def _write(store: Store, repo: Path, cited: str) -> str:
    """A record citing `cited`, written at `repo` with no home row."""
    written = store.write(
        content=f"The service's entry point lives in `{cited}`.",
        scopes=["tools"],
        origin=Origin(
            cwd=str(repo), repo=_REMOTE, branch="main", worktree_root=str(repo)
        ),
    )
    return written.id


async def test_only_a_record_with_a_home_shows_a_commit_drift(
    memory_dir: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    this_machine: MachineIdentity,
) -> None:
    """One homed and one unhomed record in the caller's repository, both
    verified at HEAD and both with a later commit to the file they cite:
    `memory_show` shows a commit drift on the homed one only."""
    repo = _repo(tmp_path / "work" / "svc")
    store = Store(memory_dir)
    homed = _write(store, repo, "src/a.py")
    unhomed = _write(store, repo, "src/b.py")
    server = _server_at(store, memory_dir, repo, monkeypatch)
    # memory_verify stamps the record and homes it at the caller's checkout;
    # the store's own stamp leaves the other with no home row.
    await call_tool(
        server, "memory_verify", {"id": homed, "verified_paths": ["src/a.py"]}
    )
    store.mark_verified(
        unhomed,
        verified_paths=["src/b.py"],
        verified_head=_git(repo, "rev-parse", "HEAD"),
    )
    model = Membership(store, this_machine.id)
    assert model.home(homed) is not None
    assert model.home(unhomed) is None
    _change(repo, "a.py")
    _change(repo, "b.py")

    shown: set[str] = set()
    for rid in (homed, unhomed):
        drift = (await call_tool(server, "memory_show", {"id": rid})).get(
            "commit_drift"
        )
        if drift is not None and drift["commits_since_verify"]:
            shown.add(rid)
    assert shown == {homed}

    store.close()


@pytest.mark.parametrize("changed_in", ["home", "caller"])
async def test_a_linked_worktree_counts_its_own_commits(
    changed_in: str,
    memory_dir: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    this_machine: MachineIdentity,
) -> None:
    """A record homed at checkout A, read from B, a linked worktree of A
    made before any change. A commit to the cited file in A only is not in
    B's history: `memory_show` from B shows no drift. The same commit in B
    only is counted."""
    repo = _repo(tmp_path / "work" / "svc")
    linked = tmp_path / "work" / "svc-side"
    _git(repo, "worktree", "add", "-q", "-b", "side", str(linked))
    store = Store(memory_dir)
    rid = _write(store, repo, "src/a.py")
    server = _server_at(store, memory_dir, repo, monkeypatch)
    await call_tool(
        server, "memory_verify", {"id": rid, "verified_paths": ["src/a.py"]}
    )
    assert Membership(store, this_machine.id).home(rid) is not None
    _change(repo if changed_in == "home" else linked, "a.py")

    _stand_at(linked, monkeypatch, branch="side")
    shown = await call_tool(server, "memory_show", {"id": rid})
    counted = shown.get("commit_drift", {}).get("commits_since_verify", 0)
    assert counted == (0 if changed_in == "home" else 1)
    store.close()


# ---------------------------------------------------------------------------
# One read of the caller's object store per cited commit (ENG-192, G3)
# ---------------------------------------------------------------------------


class _StandInModel:
    """A membership model whose every record is homed in one project whose
    home checkout has no live view here, read by a caller standing in the
    checkout at `root`: each cited commit is resolved in the caller's
    store (`ClaimAnchor.commit_root`), the read the memo keeps."""

    def __init__(self, root: Path) -> None:
        self.root = str(root)

    def home(self, record_id: str) -> Home:
        return Home(
            record_id=record_id,
            kind="record",
            project="p-elsewhere",
            checkout="k-home",
            rule="test",
            decided="2026-01-01T00:00:00Z",
            recorded_project="p-elsewhere",
        )

    def homes(self, record_ids: Sequence[str]) -> dict[str, Home]:
        return {rid: self.home(rid) for rid in record_ids}

    def anchor(self, record_id: str, caller: Any) -> tuple[str | None, str]:
        return None, "no_live_checkout"

    def checkout(self, checkout_id: str) -> SimpleNamespace:
        return SimpleNamespace(id=checkout_id, views=(), remotes=())

    def live_view(self, checkout: Any) -> str:
        return self.root


def _stand_in(root: Path) -> Anchoring:
    caller = SimpleNamespace(checkout="k-caller")
    return Anchoring(cast(Any, _StandInModel(root)), cast(Any, caller))


def test_the_memo_keeps_at_most_its_cap(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Past `_HELD_COMMIT_MEMO_CAP` the least recently asked answer is
    dropped and read again when asked again; the memo never holds more."""
    asked: list[str] = []

    def counted(root: str | Path, sha: str) -> bool:
        asked.append(sha)
        return sha == "a" * 40

    monkeypatch.setattr(verify_anchoring, "holds_commit", counted)
    monkeypatch.setattr(verify_anchoring, "_HELD_COMMIT_MEMO_CAP", 2)
    anchoring = _stand_in(tmp_path)
    shas = ["a" * 40, "b" * 40, "a" * 40, "c" * 40, "b" * 40, "a" * 40]
    answers = [anchoring.holds(str(tmp_path), sha) for sha in shas]
    assert answers == [True, False, True, False, False, True]
    # a and b read; a answered from the memo; c read, b dropped; b read
    # again, a dropped; a read again, c dropped.
    assert asked == ["a" * 40, "b" * 40, "c" * 40, "b" * 40, "a" * 40]
    assert len(anchoring._held) == 2
