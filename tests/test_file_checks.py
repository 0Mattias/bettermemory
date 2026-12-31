"""What a search and `memory_show` say of the files a memory names.

Each case runs the real server in a real repository (`Shop`): what is there
is not called missing, what is gone is not passed over, and where nobody can
tell, the reply says so.
"""

from __future__ import annotations

import asyncio
import errno
import os
import shutil
import threading
import time
from pathlib import Path
from typing import Any

import pytest

from bettermemory import disk_answers, verify_anchoring
from bettermemory.store import Store

from ._mcp import call_tool
from .test_hunt_verify import FRESH, RECOMMENDED, Shop, shop
from .test_search_drift import _hits

__all__ = ["shop"]

pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")


def _hit(shop: Shop, query: str, id: str) -> dict[str, Any]:
    hits = _hits(asyncio.run(call_tool(shop.server, "memory_search", {"query": query})))
    return next(hit for hit in hits if hit["id"] == id)


# ---------------------------------------------------------------------------
# One memory never ends a search or a show
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("text", ["\\ \\ .", "\\ \\", "\t\\ ,"])
def test_a_text_of_escaped_blanks_can_be_found_and_shown(shop: Shop, text: str) -> None:
    id = shop.write(f"The prompt escapes `{text}` before the shell reads it.")
    assert _hit(shop, "prompt escapes shell", id)["staleness_verdict"] == FRESH
    assert shop.verdict(id) == FRESH


def test_an_office_lock_file_is_a_file_of_the_project(shop: Shop) -> None:
    """``~$`` opens no home folder: nobody's name starts with ``$``."""
    shop.commit({"README.md": "shop\n"})
    id = shop.write("The quarterly report is closed before the export runs.")
    shop.call("memory_verify", id=id, verified_absent_paths=["~$report.docx"])
    assert _hit(shop, "quarterly report export", id)["staleness_verdict"] == FRESH
    assert shop.verdict(id) == FRESH
    shop.put({"~$report.docx": ""})
    shown = shop.call("memory_show", id=id)
    assert shown["staleness_verdict"] == RECOMMENDED
    assert "Attested absent but present" in shown["reason"]


def test_an_office_lock_file_opens_no_home_where_any_name_has_one(
    shop: Shop, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Windows takes every name behind ``~`` for an account's, beside one's
    own, and looked for the file there."""
    real = os.path.expanduser

    def beside(path: str | os.PathLike[str]) -> str:
        text = os.fspath(path)
        named = text[:1] == "~" and text[1:2] not in ("", "/", os.sep)
        return real("~") + "/../" + text[1:] if named else real(text)

    monkeypatch.setattr(os.path, "expanduser", beside)
    test_an_office_lock_file_is_a_file_of_the_project(shop)


def test_a_home_nobody_has_does_not_end_a_search(shop: Shop) -> None:
    shop.commit({"README.md": "shop\n"})
    id = shop.write("Old mail lies in the home of the former admin.")
    shop.call("memory_verify", id=id, verified_absent_paths=["~nobody-here/mail.txt"])
    assert _hit(shop, "old mail former admin", id)["staleness_verdict"] == FRESH
    assert shop.verdict(id) == FRESH


def test_a_check_that_breaks_is_that_memorys_alone(
    shop: Shop, monkeypatch: pytest.MonkeyPatch
) -> None:
    good = shop.write("The importer reads the export folder twice a day.")
    bad = shop.write("The importer writes a report after each export.")
    real = verify_anchoring.detect_path_drift

    def breaks(body: str, **more: Any) -> Any:
        if "report" in body:
            raise RuntimeError("cannot read this one")
        return real(body, **more)

    monkeypatch.setattr(verify_anchoring, "detect_path_drift", breaks)
    assert _hit(shop, "importer export", good)["staleness_verdict"] == FRESH
    hit = _hit(shop, "importer export", bad)
    shown = shop.call("memory_show", id=bad)
    for row in (hit, shown):
        assert row["staleness_verdict"] == RECOMMENDED
        assert "could not be checked (RuntimeError)" in row["reason"]


# ---------------------------------------------------------------------------
# A project below a folder whose name has spaces
# ---------------------------------------------------------------------------


@pytest.mark.parametrize(
    "above", ["work in progress", "code - personal", "my app", "Work (old)", "a and b"]
)
def test_a_deleted_file_is_noticed_wherever_the_project_lies(
    tmp_path: Path, store: Store, monkeypatch: pytest.MonkeyPatch, above: str
) -> None:
    (tmp_path / above).mkdir()
    shop = Shop(tmp_path / above / "shop", store, monkeypatch.chdir)
    shop.commit({"src/pool.py": "SIZE = 4\n", "src/keep.py": ""})
    told = [
        shop.write("The pool size is set in src/pool.py."),
        shop.write(f"Workers share the pool of `{shop.root}/src/pool.py` alone."),
        shop.write(f"Tests shrink the pool, see {shop.root}/src/pool.py, first."),
        shop.checked("One pool serves every worker (src/pool.py)."),
    ]
    assert [shop.verdict(id) for id in told] == [FRESH] * 4
    (shop.root / "src/pool.py").unlink()
    for id in told:
        shown = shop.call("memory_show", id=id)
        assert shown["staleness_verdict"] != FRESH, id
        assert "src/pool.py" in shown["reason"].replace(os.sep, "/")


# ---------------------------------------------------------------------------
# "Gone" is what the disk said, and nothing else is
# ---------------------------------------------------------------------------


def _refuse(monkeypatch: pytest.MonkeyPatch, below: Path, code: int) -> None:
    """Every look at `below` or under it ends in the error `code`."""
    real = os.stat

    def stat(path: Any, *args: Any, **more: Any) -> os.stat_result:
        name = os.fspath(path) if not isinstance(path, int) else ""
        if isinstance(name, str) and Path(name).is_relative_to(below):
            raise OSError(code, os.strerror(code), name)
        return real(path, *args, **more)

    monkeypatch.setattr(os, "stat", stat)


@pytest.mark.parametrize("code", [errno.EACCES, errno.ENOTCONN, errno.EIO])
def test_a_checked_file_the_disk_will_not_speak_of_is_not_missing(
    shop: Shop, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, code: int
) -> None:
    disk = tmp_path / "disk"
    disk.mkdir()
    (disk / "backup.sh").write_text("true\n")
    shop.commit({"README.md": "shop\n"})
    named = shop.write(f"The nightly job is {disk}/backup.sh.")
    checked = shop.checked(f"The nightly job runs {disk}/backup.sh at two.")
    with monkeypatch.context() as patched:
        _refuse(patched, disk, code)
        for id in (named, checked):
            shown = shop.call("memory_show", id=id)
            assert shown["staleness_verdict"] == FRESH
            assert shown["paths"][f"{disk}/backup.sh"] == "unconfirmed: not_readable"
        kept = shop.check(checked)
        assert kept["verified_absent_paths"] == []
        assert kept["verified_paths"] == [f"{disk}/backup.sh"]
    (disk / "backup.sh").unlink()
    assert FRESH not in (shop.verdict(named), shop.verdict(checked))


def test_a_disk_that_does_not_answer_holds_one_search_up_for_a_moment(
    shop: Shop, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    disk = tmp_path / "nas"
    disk.mkdir()
    shop.commit({"README.md": "shop\n"})
    kinds = ("western", "comedy", "thriller", "musical", "cartoon")
    names = [f"{disk}/films/{kind}.mkv" for kind in kinds]
    ids = [
        shop.write(f"The film night {kind} is in {name}.")
        for kind, name in zip(kinds, names, strict=True)
    ]
    back = threading.Event()
    asked: list[str] = []
    real_stat, real_lstat = os.stat, os.lstat

    def slow(real: Any) -> Any:
        def ask(path: Any, *args: Any, **more: Any) -> os.stat_result:
            if isinstance(path, str) and Path(path).is_relative_to(disk):
                asked.append(path)
                back.wait(60)
            return real(path, *args, **more)

        return ask

    monkeypatch.setattr(disk_answers, "WAIT_SECONDS", 0.3)
    monkeypatch.setattr(os, "stat", slow(real_stat))
    monkeypatch.setattr(os, "lstat", slow(real_lstat))
    disk_answers._forget()
    try:
        began = time.monotonic()
        hit = _hit(shop, "film night western", ids[0])
        shown = shop.call("memory_show", id=ids[4])
        assert time.monotonic() - began < 10
        assert asked == [str(disk)]
        assert hit["staleness_verdict"] == shown["staleness_verdict"] == FRESH
        assert shown["paths"] == {names[4]: "unconfirmed: no_answer"}
    finally:
        back.set()
    # It answers again, and nothing has to be told so.
    for _ in range(100):
        if shop.call("memory_show", id=ids[4])["paths"] == {names[4]: "missing"}:
            break
        time.sleep(0.05)
    else:
        pytest.fail("the disk's answer was never read")


@pytest.mark.parametrize(
    "name", ["/nope/run --x", "docs/a - b.md", "notes/todo list", "bin/run now"]
)
def test_a_name_like_a_command_is_looked_for(shop: Shop, name: str) -> None:
    """It was taken for a command line and attested as present."""
    shop.commit({"README.md": "shop\n"})
    id = shop.write("The release list is kept beside the notes.")
    with pytest.raises(Exception, match="do not exist on this machine"):
        shop.call("memory_verify", id=id, verified_paths=[name])
    if not name.startswith("/"):
        shop.put({name: ""})
        shop.call("memory_verify", id=id, verified_paths=[name])
        assert shop.verdict(id) == FRESH
        (shop.root / name).unlink()
        assert shop.verdict(id) != FRESH


def test_a_sparse_checkout_set_in_an_included_file_is_one(shop: Shop) -> None:
    shop.commit({"app/run.py": "", "docs/guide.md": "", "README.md": "shop\n"})
    id = shop.checked("The guide is docs/guide.md, for the app.")
    shop.git("sparse-checkout", "set", "app")
    shop.git("config", "--worktree", "--unset", "core.sparseCheckout", ok=False)
    shop.git("config", "--unset", "core.sparseCheckout", ok=False)
    (shop.root / ".git" / "more").write_text("[core]\n\tsparseCheckout = true\n")
    shop.git("config", "include.path", "more")
    assert not (shop.root / "docs/guide.md").exists()
    assert shop.git("status", "--porcelain") == ""
    shown = shop.call("memory_show", id=id)
    assert shown["staleness_verdict"] == FRESH
    assert "unconfirmed: sparse_checkout" in shown["paths"].values()


# ---------------------------------------------------------------------------
# What is said of a file is said of that file, once
# ---------------------------------------------------------------------------


def test_a_claim_is_shown_on_the_file_it_names(shop: Shop) -> None:
    """The claim on the top `a.py` stood on `sub/a.py`, which the text names."""
    shop.commit({"a.py": "N = 1\n", "sub/a.py": "N = 1\n"})
    id = shop.write("The limits stand in sub/a.py for the import.", "a.py")
    paths = shop.call("memory_show", id=id)["paths"]
    assert paths == {str(shop.root / "sub/a.py"): "present", "a.py": "claimed present"}
    (shop.root / "a.py").unlink()
    (shop.root / "sub/a.py").unlink()
    shown = shop.call("memory_show", id=id)
    assert shown["paths"]["a.py"] == "missing; claimed present"
    assert "a.py: the file is gone" in shown["reason"]


def test_a_file_in_a_dot_folder_is_listed_once(shop: Shop) -> None:
    ci = ".github/workflows/ci.yml"
    shop.commit({ci: "on: push\n"})
    id = shop.checked(f"The tests run on every push ({ci}).")
    paths = shop.call("memory_show", id=id)["paths"]
    assert paths == {str(shop.root / ci): "present, attested"}
    (shop.root / ci).unlink()
    paths = shop.call("memory_show", id=id)["paths"]
    assert paths == {str(shop.root / ci): "missing, attested or anchored"}


# ---------------------------------------------------------------------------
# Addresses and paths of another machine
# ---------------------------------------------------------------------------


@pytest.mark.skipif(os.name == "nt", reason="reads POSIX paths")
@pytest.mark.parametrize(
    "path",
    [
        "/api/v1/openapi.json",
        "/v2/files/report.csv",
        "/static/js/app.js",
        "/app/config.yaml",
        "/wp-login.php",
        "/docs/guide.html",
        "C:\\Users\\sam\\app.ini",
    ],
)
def test_an_address_is_no_missing_file(shop: Shop, path: str) -> None:
    id = shop.write(f"The proxy answers `{path}` before the service does.")
    shown = shop.call("memory_show", id=id)
    assert shown["staleness_verdict"] == FRESH
    assert shown["paths"] == {path: "read as a route, not checked"}


def test_a_folder_deleted_whole_is_still_noticed(shop: Shop, tmp_path: Path) -> None:
    folder = tmp_path / "srv" / "gitea"
    folder.mkdir(parents=True)
    (folder / "app.ini").write_text("")
    id = shop.write(f"Gitea reads its settings from {folder}/app.ini at start.")
    assert shop.verdict(id) == FRESH
    shutil.rmtree(folder.parent)
    assert shop.verdict(id) == RECOMMENDED


def test_a_dotted_folder_is_no_domain(shop: Shop, tmp_path: Path) -> None:
    """`/opt/node-v20.11/etc` made every path below `/etc` a web address."""
    top = tmp_path.parts[1]
    kept = tmp_path / "limits.conf"
    kept.write_text("")
    id = shop.write(f"Node lies in /opt/node-v20.11/{top}, its limits in {kept}.")
    kept.unlink()
    assert shop.verdict(id) == RECOMMENDED


# ---------------------------------------------------------------------------
# A checked memory whose claimed file is deleted
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("claim", ["app/limits.py", "app/limits.py::MAX=45"])
def test_a_deletion_not_yet_committed_is_noticed(shop: Shop, claim: str) -> None:
    """The text names no file, so nothing but the claim said which one."""
    shop.commit({"app/limits.py": "MAX = 45\n", "README.md": "shop\n"})
    id = shop.checked("A basket holds forty-five things at most.", claim)
    (shop.root / "app/limits.py").unlink()
    hit = _hit(shop, "basket holds things", id)
    shown = shop.call("memory_show", id=id)
    for row in (hit, shown):
        assert row["staleness_verdict"] == RECOMMENDED
        assert "the file is gone" in row["reason"]
    shop.git("checkout", "--", ".")
    assert shop.verdict(id) == FRESH
    # A value changed and not committed is the commit's to tell of.
    shop.put({"app/limits.py": "MAX = 45\n\n"})
    assert shop.verdict(id) == FRESH


def test_a_check_in_a_linked_worktree_stands_on_its_files(shop: Shop) -> None:
    shop.commit({"README.md": "shop\n"})
    shop.git("remote", "add", "origin", "https://example.com/shop.git")
    id = shop.write("A basket holds forty-five things at most.")
    tree = shop.root.parent / "feature"
    shop.git("worktree", "add", "-q", "-b", "feature", str(tree))
    (tree / "limits.py").write_text("MAX = 45\n")
    shop.git("add", "-A", at=tree)
    shop.git("commit", "-q", "-m", "limits", at=tree)
    shop.stand(tree)
    shop.call("memory_verify", id=id, claims=["limits.py"])
    assert shop.verdict(id) == FRESH


def test_a_memory_of_a_removed_worktree_can_be_checked_again(shop: Shop) -> None:
    shop.commit({"README.md": "shop\n", "limits.py": "MAX = 45\n"})
    shop.git("remote", "add", "origin", "https://example.com/shop.git")
    tree = shop.root.parent / "feature"
    shop.git("worktree", "add", "-q", "-b", "feature", str(tree))
    shop.stand(tree)
    (tree / "promo.py").write_text("CAP = 10\n")
    (tree / "rates").mkdir()
    (tree / "rates/lamps.toml").write_text("rate = 1\n")
    shop.git("add", "-A", at=tree)
    shop.git("commit", "-q", "-m", "vouchers", at=tree)
    held = shop.write("`limits.py` holds the cap of a basket.", "limits.py")
    lost = shop.write("`promo.py` holds the cap of a voucher.", "promo.py")
    told = shop.write("The lamp shop reads its rates from rates/lamps.toml.")
    shop.stand(shop.root)
    shop.git("worktree", "remove", "--force", str(tree))
    head = shop.git("rev-parse", "HEAD")
    assert shop.call("memory_verify", id=held)["verified_head"] == head
    assert shop.verdict(held) == FRESH
    # A file only that branch had is not here to be looked at.
    assert shop.call("memory_verify", id=lost)["verified_head"] is None
    assert shop.call("memory_verify", id=told)["verified_head"] is None
    shop.commit({"limits.py": "MAX = 60\n"})
    assert shop.verdict(held) == RECOMMENDED


@pytest.mark.parametrize("renamed", [False, True])
def test_a_merge_that_keeps_a_file_one_side_dropped_says_nothing(
    shop: Shop, renamed: bool
) -> None:
    shop.commit({"README.md": "shop\n", "limits.py": "MAX = 45\n"})
    shop.git("checkout", "-q", "-b", "side")
    if renamed:
        shop.git("mv", "limits.py", "caps.py")
    else:
        shop.git("rm", "-q", "limits.py")
    shop.git("commit", "-q", "-m", "drop the limits")
    shop.git("checkout", "-q", "-")
    id = shop.checked("`limits.py` holds the cap of a basket.", "limits.py")
    shop.put({"other.py": "x = 1\n"})
    shop.git("add", "-A")
    shop.git("commit", "-q", "-m", "other")
    shop.git("merge", "-q", "--no-commit", "side", ok=False)
    shop.git("reset", "-q", "HEAD", "limits.py", ok=False)
    shop.git("checkout", "--", "limits.py")
    shop.git("commit", "-q", "-m", "merge, keeping the limits")
    assert (shop.root / "limits.py").exists()
    assert shop.verdict(id) == FRESH
