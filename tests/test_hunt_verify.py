"""What a checked memory reads after its files changed, through the tools.

Each case runs the real server in a real repository: a memory is written,
checked with `memory_update(id, verified=True)`, the repository moves on, and
`memory_show` answers. A memory that went false must ask for a check, and one
that stayed true must not.
"""

from __future__ import annotations

import asyncio
import os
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
from bettermemory.verify_candidates import _CITED_FILE_RE
from bettermemory.verify_trees import Trees

from ._mcp import call_tool
from .test_claims import _unreadable_dir_is_enforceable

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


# ---------------------------------------------------------------------------
# What a merge took back (git-1, git-2)
# ---------------------------------------------------------------------------


def test_a_merge_that_takes_a_change_back_asks_for_a_check(shop: Shop) -> None:
    """The conflict taken the branch's way: no commit of the branch touched
    the value, and the merge equals the branch, so no diff shows it."""
    shop.commit({"net.py": "RETRIES = 1\nTIMEOUT = 5\n", "README.md": "shop\n"})
    shop.git("switch", "-q", "-c", "feat")
    shop.commit({"net.py": "RETRIES = 2\nTIMEOUT = 5\n"})
    shop.git("switch", "-q", "main")
    shop.commit({"net.py": "RETRIES = 1\nTIMEOUT = 30\n"})
    gone = shop.checked("Requests give up after 30 seconds.", "net.py::TIMEOUT=30")
    shop.git("merge", "-q", "feat", ok=False)
    shop.git("checkout", "-q", "--theirs", "net.py")
    shop.commit(says="merge feat")
    shown = shop.call("memory_show", id=gone)
    assert shown["staleness_verdict"] == RECOMMENDED
    assert shown["commit_drift"]["claim_drift"]["drifted"] == ["net.py::TIMEOUT=30"]


def test_a_merge_that_keeps_what_was_claimed_says_nothing(shop: Shop) -> None:
    """The same history with the conflict resolved right: the claim holds."""
    base = "RETRIES = 1\nTIMEOUT = 5\n\n\ndef send():\n    return 1\n"
    shop.commit({"net.py": base})
    shop.git("switch", "-q", "-c", "feat")
    shop.commit({"net.py": base.replace("return 1", "return 2")})
    shop.git("switch", "-q", "main")
    fast = base.replace("TIMEOUT = 5", "TIMEOUT = 30")
    shop.commit({"net.py": fast})
    id = shop.checked("Requests give up after 30 seconds.", "net.py::TIMEOUT=30")
    shop.git("merge", "-q", "--no-ff", "-m", "merge feat", "feat")
    assert (shop.root / "net.py").read_text() == fast.replace("return 1", "return 2")
    assert shop.verdict(id) == FRESH


def test_a_merge_that_keeps_only_the_old_files_asks_for_a_check(shop: Shop) -> None:
    shop.commit({"net.py": "TIMEOUT = 5\n", "README.md": "shop\n"})
    shop.git("switch", "-q", "-c", "next")
    shop.commit({"new.txt": "x\n"})
    shop.git("switch", "-q", "main")
    shop.commit({"net.py": "TIMEOUT = 30\n"})
    gone = shop.checked("The timeout in net.py is 30.")
    true = shop.checked("README.md names the shop.")
    shop.git("switch", "-q", "next")
    shop.git("merge", "-q", "-s", "ours", "-m", "next replaces main", "main")
    shop.git("switch", "-q", "main")
    shop.git("merge", "-q", "--ff-only", "next")
    assert (shop.root / "net.py").read_text() == "TIMEOUT = 5\n"
    shown = shop.call("memory_show", id=gone)
    assert shown["staleness_verdict"] == RECOMMENDED
    assert shown["commit_drift"]["commits_since_verify"] == 1
    assert shop.verdict(true) == FRESH


# ---------------------------------------------------------------------------
# A stamp whose commit HEAD left behind (verify-5, git-6)
# ---------------------------------------------------------------------------


def _stamp_on_a_branch(shop: Shop, *claims: str) -> str:
    shop.commit({"src/app.py": "PORT = 1\n", "README.md": "shop\n"})
    shop.git("switch", "-q", "-c", "feat")
    shop.commit({"README.md": "the shop\n"})
    id = shop.checked("The port is set in src/app.py.", *claims)
    assert shop.verdict(id) == FRESH
    return id


@pytest.mark.parametrize("claims", [(), ("src/app.py::PORT=1",)])
def test_a_check_outlives_a_squash_merge(shop: Shop, claims: tuple[str, ...]) -> None:
    id = _stamp_on_a_branch(shop, *claims)
    shop.git("switch", "-q", "main")
    assert shop.verdict(id) == FRESH
    shop.git("merge", "-q", "--squash", "feat")
    shop.commit(says="squashed")
    shown = shop.call("memory_show", id=id)
    assert shown["staleness_verdict"] == FRESH
    assert shown["commit_drift"]["basis"] == "content"
    shop.commit({"src/app.py": "PORT = 2\n"})
    assert shop.verdict(id) != FRESH


def test_a_check_outlives_an_amended_message(shop: Shop) -> None:
    id = _stamp_on_a_branch(shop)
    shop.git("commit", "-q", "--amend", "-m", "better words")
    assert shop.verdict(id) == FRESH
    shop.put({"src/app.py": "PORT = 2\n"})
    shop.git("commit", "-q", "-a", "--amend", "-m", "another port")
    assert shop.verdict(id) != FRESH


def test_a_value_that_still_reads_as_claimed_outlives_a_squash_merge(
    shop: Shop,
) -> None:
    id = _stamp_on_a_branch(shop, "src/app.py::PORT=1")
    shop.git("switch", "-q", "main")
    shop.commit({"src/app.py": "PORT = 1\nHOST = 'a'\n"})
    # The body cites the file too, but the claim narrows it to its value.
    assert shop.verdict(id) == FRESH


# ---------------------------------------------------------------------------
# Links and submodules (git-3, git-4, verify-4)
# ---------------------------------------------------------------------------


def test_a_link_moved_to_another_file_asks_for_a_check(shop: Shop) -> None:
    (shop.root / "conf").mkdir()
    (shop.root / "conf/active.py").symlink_to("prod.py")
    shop.commit({"conf/prod.py": "WAIT = 30\n", "conf/dev.py": "WAIT = 5\n"})
    cited = shop.checked("Production waits 30 s, set in conf/active.py.")
    claimed = shop.checked("Workers wait half a minute.", "conf/active.py::WAIT=30")
    (shop.root / "conf/other.py").symlink_to("prod.py")
    shop.commit(says="another link")
    assert (shop.verdict(cited), shop.verdict(claimed)) == (FRESH, FRESH)
    (shop.root / "conf/active.py").unlink()
    (shop.root / "conf/active.py").symlink_to("dev.py")
    shop.commit(says="use dev")
    assert (shop.verdict(cited), shop.verdict(claimed)) == (RECOMMENDED, RECOMMENDED)


def test_a_link_moved_long_ago_is_found_without_reading_every_commit(
    shop: Shop, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The commit that moved the link is looked for among the newest: with
    thousands since, a search waited seconds after each new commit."""
    shop.put({"staging.yaml": "a: 1\n", "production.yaml": "a: 2\n"})
    (shop.root / "current.yaml").symlink_to("staging.yaml")
    shop.commit()
    id = shop.checked("The settings in force are in current.yaml.")
    (shop.root / "current.yaml").unlink()
    (shop.root / "current.yaml").symlink_to("production.yaml")
    shop.commit()
    lines = ["from refs/heads/main^0\n"] + [""] * 299
    subprocess.run(
        ["git", "fast-import", "--quiet"],
        input="".join(
            "commit refs/heads/main\ncommitter T <t@example.com> 1900000000 +0000\n"
            f"data 1\nx\n{first}M 100644 inline n.txt\ndata <<E\n{n}\nE\n\n"
            for n, first in enumerate(lines)
        ).encode(),  # as text, Windows ends its lines in \r\n
        cwd=shop.root,
        check=True,
    )
    shop.git("reset", "-q", "--hard")
    read: set[str] = set()
    commit = Trees.commit

    def reading(self: Trees, sha: str, folder: str = "") -> Any:
        read.add(sha)
        return commit(self, sha, folder)

    monkeypatch.setattr(Trees, "commit", reading)
    assert shop.verdict(id) == RECOMMENDED
    assert len(read) < 250


def test_a_submodule_moved_to_a_commit_that_changed_the_file(shop: Shop) -> None:
    library = shop.root.parent / "lib"
    library.mkdir()
    shop.git("init", "-q", "-b", "main", at=library)

    def release(files: dict[str, str]) -> None:
        for name, text in files.items():
            (library / name).write_text(text)
        shop.git("add", "-A", at=library)
        shop.git("commit", "-q", "-m", "release", at=library)

    def bump() -> None:
        shop.git("pull", "-q", at=shop.root / "vendor/lib")
        shop.commit(says="bump lib")

    release({"limits.py": "RETRIES = 3\n", "other.py": "A = 1\n"})
    shop.commit({"README.md": "shop\n"})
    shop.git("submodule", "add", "-q", str(library), "vendor/lib")
    shop.commit(says="add lib")
    cited = shop.checked("vendor/lib/limits.py retries three times.")
    claimed = shop.checked("The library retries.", "vendor/lib/limits.py::RETRIES=3")
    release({"other.py": "A = 2\n"})
    bump()
    assert (shop.verdict(cited), shop.verdict(claimed)) == (FRESH, FRESH)
    release({"limits.py": "RETRIES = 0\n"})
    bump()
    assert (shop.verdict(cited), shop.verdict(claimed)) == (RECOMMENDED, RECOMMENDED)


# ---------------------------------------------------------------------------
# A commit that leaves things as they were checked (verify-6)
# ---------------------------------------------------------------------------


def test_the_commit_of_the_checked_value_is_no_drift(shop: Shop) -> None:
    shop.commit({"src/app.py": "PORT = 1\n"})
    shop.put({"src/app.py": "PORT = 8080\n"})
    id = shop.checked("The server listens on 8080.", "src/app.py::PORT=8080")
    shop.commit(says="port 8080")
    assert shop.verdict(id) == FRESH
    shop.commit({"src/app.py": "PORT = 9\n"})
    assert shop.verdict(id) == RECOMMENDED


@pytest.mark.parametrize("claims", [(), ("src/cart.ts",), ("src/app.py::expire",)])
def test_the_commit_of_a_checked_file_is_no_drift(
    shop: Shop, claims: tuple[str, ...]
) -> None:
    """The usual order of work: edit, check, then commit."""
    old = {"src/cart.ts": "ttl = 48\n", "src/app.py": "def expire():\n    return 48\n"}
    new = {"src/cart.ts": "ttl = 6\n", "src/app.py": "def expire():\n    return 6\n"}
    shop.commit(old)
    shop.put(new)
    id = shop.checked("Carts expire after 6 hours, see src/cart.ts.", *claims)
    assert shop.verdict(id) == FRESH
    shop.put({"notes.md": "other work\n"})
    shop.git("add", "notes.md")
    shop.git("commit", "-q", "-m", "something else first")
    assert shop.verdict(id) == FRESH
    shop.commit(says="six hours")
    assert shop.verdict(id) == FRESH
    shop.commit({name: text.replace("6", "7") for name, text in new.items()})
    assert shop.verdict(id) == RECOMMENDED


@pytest.mark.parametrize("claims", [(), ("a.py::A=2", "b.py::B=2")])
def test_checked_files_may_be_committed_one_after_another(
    shop: Shop, claims: tuple[str, ...]
) -> None:
    shop.commit({"a.py": "A = 1\n", "b.py": "B = 1\n"})
    shop.put({"a.py": "A = 2\n", "b.py": "B = 2\n"})
    id = shop.checked("Both are two, see a.py and b.py.", *claims)
    shop.git("commit", "-q", "-m", "the first", "a.py")
    assert shop.verdict(id) == FRESH
    shop.git("commit", "-q", "-m", "the second", "b.py")
    assert shop.verdict(id) == FRESH
    shop.commit({"b.py": "B = 1\n"})
    # As the stamp's commit has it, and committed otherwise in between.
    assert shop.verdict(id) == RECOMMENDED


def test_a_checked_file_committed_with_another_text_asks_for_a_check(
    shop: Shop,
) -> None:
    shop.commit({"src/cart.ts": "ttl = 48\n"})
    shop.put({"src/cart.ts": "ttl = 6\n"})
    id = shop.checked("Carts expire after 6 hours, see src/cart.ts.")
    shop.commit({"src/cart.ts": "ttl = 12\n"})
    assert shop.verdict(id) == RECOMMENDED
    shop.commit({"src/cart.ts": "ttl = 48\n"})
    # Back at the text the stamp's commit holds, which is not what was checked.
    assert shop.verdict(id) == RECOMMENDED


def test_a_new_and_a_deleted_file_are_compared_as_they_were_checked(
    shop: Shop,
) -> None:
    shop.commit({"src/old.py": "A = 1\n", "src/app.py": "B = 1\n"})
    shop.put({"src/new.py": "A = 1\n"})
    (shop.root / "src/old.py").unlink()
    id = shop.checked("src/old.py became src/new.py.")
    assert shop.store.load_one(id).verified_blobs == {
        "src/old.py": None,
        "src/new.py": shop.git("hash-object", "src/new.py"),
    }
    shop.commit(says="move it")
    assert shop.verdict(id) == FRESH
    shop.commit({"src/new.py": "A = 2\n"})
    assert shop.verdict(id) == RECOMMENDED


def test_a_check_of_committed_files_keeps_nothing_more(shop: Shop) -> None:
    shop.commit({"src/cart.ts": "ttl = 48\n"})
    id = shop.checked("Carts expire after 48 hours, see src/cart.ts.")
    assert shop.store.load_one(id).verified_blobs is None
    assert '"verified_blobs"' not in shop.store.log_rows()[-1].payload
    shop.put({"src/cart.ts": "ttl = 6\n"})
    shop.check(id)
    assert shop.store.load_one(id).verified_blobs is not None
    shop.call("memory_update", id=id, content="Carts expire, see src/cart.ts.")
    assert shop.store.load_one(id).verified_blobs is None


def test_the_next_value_of_a_key_starts_unchecked(shop: Shop) -> None:
    shop.commit({"src/cart.ts": "ttl = 48\n"})
    shop.put({"src/cart.ts": "ttl = 6\n"})
    slot = ["projects:shop", "key:cart-ttl"]
    first = shop.call(
        "memory_write", content="Six hours, see src/cart.ts.", scopes=slot, force=True
    )
    shop.check(first["id"])
    assert shop.store.load_one(first["id"]).verified_blobs is not None
    shop.call(
        "memory_write", content="Nine hours, see src/cart.ts.", scopes=slot, force=True
    )
    (held,) = [m for m in shop.store.load_all() if "key:cart-ttl" in m.scopes]
    assert held.verified_head is None and held.verified_blobs is None


def test_a_change_taken_back_is_no_drift(shop: Shop) -> None:
    shop.commit({"src/app.py": "PORT = 1\n"})
    id = shop.checked("The port is set in src/app.py.")
    shop.commit({"src/app.py": "PORT = 2\n"})
    assert shop.verdict(id) == RECOMMENDED
    shop.git("revert", "--no-edit", "HEAD")
    assert shop.verdict(id) == FRESH


# ---------------------------------------------------------------------------
# Another working tree of the repository (git-7)
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("claims", [(), ("src/a.py::A=1",)])
def test_a_check_in_a_linked_worktree_clears_its_own_warning(
    shop: Shop, claims: tuple[str, ...]
) -> None:
    shop.git("remote", "add", "origin", "https://example.com/acme/shop.git")
    shop.commit({"src/a.py": "A = 1\nB = 1\n", "README.md": "shop\n"})
    feat = shop.root.parent / "feat"
    shop.git("worktree", "add", "-q", "-b", "feat", str(feat))
    id = shop.checked("src/a.py holds the constant A for the importer.", *claims)
    (feat / "src/a.py").write_text("A = 1\nB = 2\n")
    shop.git("commit", "-q", "-a", "-m", "b is 2", at=feat)
    shop.stand(feat)
    assert shop.verdict(id) == (FRESH if claims else RECOMMENDED)
    stamped = shop.check(id)["verified_head"]
    assert stamped == shop.git("rev-parse", "HEAD", at=feat)
    assert shop.verdict(id) == FRESH
    # The home's file is another version: what was looked at says nothing of it
    # beyond the value a claim names.
    shop.stand(shop.root)
    assert (shop.verdict(id) == FRESH) is bool(claims)
    shop.git("merge", "-q", "feat")
    assert shop.verdict(id) == FRESH


def test_a_claim_the_linked_worktree_contradicts_refuses_the_check(
    shop: Shop,
) -> None:
    shop.git("remote", "add", "origin", "https://example.com/acme/shop.git")
    shop.commit({"src/a.py": "A = 1\n"})
    feat = shop.root.parent / "feat"
    shop.git("worktree", "add", "-q", "-b", "feat", str(feat))
    id = shop.checked("The importer needs one.", "src/a.py::A=1")
    (feat / "src/a.py").write_text("A = 2\n")
    shop.git("commit", "-q", "-a", "-m", "a is 2", at=feat)
    shop.stand(feat)
    with pytest.raises(Exception, match="currently `2`, not `1`"):
        shop.check(id)
    shop.stand(shop.root)
    assert shop.verdict(id) == FRESH


# ---------------------------------------------------------------------------
# File names the reader did not know (verify-2)
# ---------------------------------------------------------------------------

_NAMES = (
    "src/net.c",
    "src/net.h",
    "core/plot.R",
    "migrations/0002_orders.sql",
    "docs/2fa.md",
    "docs/übersicht.md",
    "app/[id]/page.tsx",
    "app/[...slug]/page.tsx",
    "app/(auth)/login/page.tsx",
    "src/routes/+page.svelte",
    "packages/@acme/ui/index.ts",
    "app/routes/$slug.tsx",
    "lib/app/user.ex",
    "web/index.mjs",
    "db/schema.graphql",
)


def test_a_cited_file_is_compared_whatever_its_name(shop: Shop) -> None:
    shop.commit({name: f"one {name}\n" for name in _NAMES})
    checked = {name: shop.write(f"The rule is written in {name}.") for name in _NAMES}
    for name, id in checked.items():
        assert shop.check(id)["verified_paths"] == [name]
    unchecked = {name: shop.write(f"See `{name}` for it.") for name in _NAMES}
    # "Written in one file" against "written in another" is filed as a
    # disagreement, which is not what is asked here.
    for row in shop.store.list_conflicts():
        shop.store.delete_conflict(row["id"])
    shop.commit({name: f"two {name}\n" for name in _NAMES})
    read = {name: shop.verdict(id) for name, id in checked.items()}
    assert read == dict.fromkeys(_NAMES, RECOMMENDED)
    assert {shop.verdict(id) for id in unchecked.values()} == {FRESH}
    for name in _NAMES:
        (shop.root / name).unlink()
    shop.commit(says="gone")
    read = {name: shop.verdict(id) for name, id in unchecked.items()}
    assert FRESH not in read.values(), read


@pytest.mark.parametrize(
    "text",
    [
        "Version 3.16.0 of docs.rs/serde and/or v3.16.0rc1, i.e. U.S. only at 3 p.m.",
        "A ratio of 1/2.5 beat 9/10.The rest of read/write.access is e.g. open.",
        "See python.org/3/library/os.html, s3://logs/2024/a.csv and me@example.com.",
        "Call f(x)/g.py(a)[0] or list[int], then dict[str, int].",
    ],
)
def test_prose_that_looks_like_a_path_asks_for_nothing(shop: Shop, text: str) -> None:
    shop.commit({"README.md": "shop\n"})
    never, id = shop.write(f"First: {text}"), shop.checked(f"Second: {text}")
    shop.commit({"README.md": "the shop\n"})
    assert (shop.verdict(never), shop.verdict(id)) == (FRESH, FRESH)


@pytest.mark.parametrize(
    ("text", "cited"),
    [
        ("[src/a.py](src/a.py)", ["src/a.py", "src/a.py"]),
        ("(src/a.py) @src/a.py +src/a.py", ["src/a.py"] * 3),
        (
            "see src/a.py:12, src/net.c; and main.c.",
            ["src/a.py", "src/net.c", "main.c"],
        ),
        ("-leading.md /opt/x-y/src/cli.ts", []),
        (
            "build/Makefile and docker/Dockerfile, not a Makefile.",
            ["build/Makefile", "docker/Dockerfile", "Makefile"],
        ),
        ("remakefile, Makefiles, Makefile/x and MyDockerfile", []),
    ],
)
def test_a_citation_ends_where_the_sentence_goes_on(
    text: str, cited: list[str]
) -> None:
    assert [m.group(1) for m in _CITED_FILE_RE.finditer(text)] == cited


@pytest.mark.parametrize("name", ["Makefile", "docker/Dockerfile", "setup.cfg"])
def test_a_commit_to_a_cited_file_asks_for_a_check(shop: Shop, name: str) -> None:
    """Whether or not the file's name has an extension."""
    shop.commit({name: "one\n", "a.py": "A = 1\n"})
    id = shop.checked(f"The release is described in `{name}`.")
    shop.commit({"a.py": "A = 2\n"})
    assert shop.verdict(id) == FRESH
    shop.commit({name: "two\n"})
    assert shop.verdict(id) == RECOMMENDED


@pytest.mark.parametrize(
    "place", ["app.py::A", "app.py:1,3", "app.py#L3", "app.py:L3", "Makefile:all"]
)
def test_a_place_in_a_file_is_the_file(shop: Shop, place: str) -> None:
    """As with the relative path, and with the full one outside backticks. The
    full one in them was looked for by its whole spelling and called gone."""
    shop.commit({"app.py": "A = 1\n", "Makefile": "all:\n", "b.txt": "b\n"})
    id = shop.checked(f"The service starts in `{shop.root / place}`.")
    shop.commit({"b.txt": "c\n"})
    assert shop.verdict(id) == FRESH
    shop.commit({"app.py": "A = 2\n", "Makefile": "none:\n"})
    assert shop.verdict(id) == RECOMMENDED


def test_a_mark_that_belongs_to_the_name_stays(shop: Shop) -> None:
    name = "lib3.11:amd64.list" if os.name != "nt" else "lib3.11#amd64.list"
    shop.commit({name: "x\n"})
    assert shop.verdict(shop.write(f"The files are in `{shop.root / name}`.")) == FRESH


# ---------------------------------------------------------------------------
# A memory written in a package folder (verify-3)
# ---------------------------------------------------------------------------


def test_a_path_written_in_a_package_folder_is_read_there(shop: Shop) -> None:
    package = shop.root / "packages/api"
    files = {"packages/api/src/pool.ts": "5\n", "packages/api/src/app.py": "A = 1\n"}
    shop.commit({**files, "src/app.py": "ROOT = 1\n", "docs/plan.md": "x\n"})
    shop.stand(package)
    only = shop.write("The pool size is set in src/pool.ts.")
    both = shop.write("The port of the api is set in src/app.py.")
    top = shop.write("The plan is in docs/plan.md.")
    assert shop.check(only)["verified_paths"] == ["packages/api/src/pool.ts"]
    assert shop.check(both)["verified_paths"] == ["packages/api/src/app.py"]
    assert shop.check(top)["verified_paths"] == ["docs/plan.md"]
    never = shop.write("Again, the pool size is in src/pool.ts.")
    shop.commit({"src/app.py": "ROOT = 2\n"})
    assert {shop.verdict(id) for id in (only, both, top, never)} == {FRESH}
    shop.commit({"packages/api/src/app.py": "A = 2\n", "docs/plan.md": "y\n"})
    assert [shop.verdict(id) for id in (only, both, top)] == [
        FRESH,
        RECOMMENDED,
        RECOMMENDED,
    ]
    (package / "src/pool.ts").unlink()
    shop.commit(says="gone")
    assert FRESH not in (shop.verdict(only), shop.verdict(never))


def test_a_refused_claim_says_where_paths_count_from(shop: Shop) -> None:
    shop.commit({"packages/api/config.toml": "x = 1\n"})
    shop.stand(shop.root / "packages/api")
    with pytest.raises(Exception, match="say `packages/api/config.toml`"):
        shop.write("The api has a config.", "config.toml")


# ---------------------------------------------------------------------------
# A path this account may not look at (verify-7)
# ---------------------------------------------------------------------------


@pytest.mark.skipif(
    not _unreadable_dir_is_enforceable(), reason="this account reads every folder"
)
def test_a_path_behind_a_closed_folder_is_not_called_missing(
    shop: Shop, tmp_path: Path
) -> None:
    closed = tmp_path / "closed"
    closed.mkdir()
    (closed / "backup.sh").write_text("true\n")
    shop.commit({"README.md": "shop\n"})
    closed.chmod(0)
    try:
        id = shop.write(f"The nightly job is {closed}/backup.sh.")
        shown = shop.call("memory_show", id=id)
        assert shown["staleness_verdict"] == FRESH
        assert shown["paths"] == {f"{closed}/backup.sh": "unconfirmed: not_readable"}
        assert shop.check(id)["verified_absent_paths"] == []
    finally:
        closed.chmod(0o700)
    (closed / "backup.sh").unlink()
    assert shop.verdict(id) == RECOMMENDED


# ---------------------------------------------------------------------------
# A memory that lists many files (verify-9)
# ---------------------------------------------------------------------------


def test_the_tenth_file_of_a_list_is_looked_at_too(shop: Shop) -> None:
    names = [f"src/step_{n:02}.py" for n in range(12)]
    shop.commit(dict.fromkeys(names, "x = 1\n"))
    text = f"The steps are {', '.join(names)}, in this order."
    id, checked = shop.write(text), shop.write(f"Again: {text}")
    assert shop.check(checked)["verified_paths"] == names
    (shop.root / names[9]).unlink()
    assert FRESH not in (shop.verdict(id), shop.verdict(checked))


# ---------------------------------------------------------------------------
# A check makes a later warning no worse
# ---------------------------------------------------------------------------


def test_a_checked_claim_that_is_false_now_says_so(shop: Shop) -> None:
    """After a check the reason counted the commits that touched the claims,
    and never said that one of them no longer holds."""
    shop.commit({"src/app.py": "PORT = 8080\n\n\ndef start():\n    pass\n"})
    id = shop.checked(
        "The app starts on 8080.", "src/app.py::PORT=8080", "src/app.py::start"
    )
    shop.put({"src/app.py": "PORT = 9000\n\n\ndef start():\n    pass\n"})
    shown = shop.call("memory_show", id=id)
    assert shown["staleness_verdict"] != FRESH, "a change not committed yet"
    shop.commit(says="move the port")
    for shown in (shop.call("memory_show", id=id), _hit(shop, id)):
        reason = shown["reason"]
        assert "No longer true in the code: src/app.py::PORT=8080" in reason
        assert "is currently `9000`" in reason
        assert reason.count("PORT=8080") == 1, reason

    # And the check that is refused names the two calls that go through.
    with pytest.raises(Exception, match="no longer hold") as refused:
        shop.check(id)
    assert "memory_update(id, content=" in str(refused.value)
    assert "bettermemory memory verify <id> --claim" in str(refused.value)
    text = "The app starts on 9000."
    done = shop.call("memory_update", id=id, content=text, standing=0)
    assert done["status"] == "committed" and shop.verdict(id) == FRESH


def _hit(shop: Shop, id: str) -> dict[str, Any]:
    found = asyncio.run(
        call_tool(shop.server, "memory_search", {"query": "app starts"})
    )
    return next(row for row in found["result"] if row["id"] == id)
