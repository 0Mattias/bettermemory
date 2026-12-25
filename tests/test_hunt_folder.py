"""Which project a save lands in when its folder changes under a session."""

from __future__ import annotations

import inspect
import os
import shutil
from collections.abc import Iterator
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import httpx2
import pytest

from bettermemory import _handlers, identity, location, origin, project_file, shim
from bettermemory.events import Recorder
from bettermemory.membership import (
    ASK,
    GLOBAL,
    INDETERMINATE,
    SEARCH_AUTO_SCOPE,
    SEARCH_UNSCOPED,
    Declaration,
)

from ._mcp import fake_ctx
from .test_identity import _call, _server
from .test_membership_resolution import (
    Lab,
    clone,
    git,
    lab,
    lab_of,
    make_repo,
    move,
    neutral_git,
    remove,
)

__all__ = ["lab", "lab_of", "neutral_git"]

pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")

posix = pytest.mark.skipif(
    os.name == "nt", reason="Windows does not delete a process's working directory"
)


# ---------------------------------------------------------------------------
# The session's folder is deleted while the shim runs in it
# ---------------------------------------------------------------------------


@pytest.fixture
def daemon_folder(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[Path]:
    """The daemon's own working directory, a plain folder outside every
    repository, as `_daemon_client.detach` sets it. The process is brought
    back afterwards, and nobody's identity is left published."""
    before = os.getcwd()
    for name in list(os.environ):
        if name.startswith("BETTERMEMORY_"):
            monkeypatch.delenv(name)
    own = tmp_path / "daemon-state"
    own.mkdir()
    token = identity._CURRENT.set(None)
    yield own
    identity._CURRENT.reset(token)
    os.chdir(before)


def _over_http(headers: dict[str, str]) -> identity.Caller:
    """The daemon's reading of one forwarded call, published."""
    caller = identity.resolve(
        SimpleNamespace(request=SimpleNamespace(headers=httpx2.Headers(headers))),
        environ={},
    )
    identity.publish(caller)
    return caller


def _shim_in(folder: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """This process as a shim started in `folder`."""
    os.chdir(folder)
    monkeypatch.setattr(shim, "_STARTED_IN", shim._own_folder(), raising=False)
    monkeypatch.setattr(shim, "_outside", shim._in_no_project(str(folder)))


@posix
def test_a_save_after_the_folder_is_cloned_again_stays_in_its_project(
    tmp_path: Path, lab: Lab, daemon_folder: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    a = make_repo(tmp_path / "a")
    lab.write("before", a)
    _shim_in(a, monkeypatch)
    aside = tmp_path / "aside"
    shutil.copytree(a, aside, symlinks=True)
    shutil.rmtree(a)
    aside.rename(a)
    headers = shim._forward_headers(None)
    os.chdir(daemon_folder)
    _over_http(headers)
    here = origin.capture().cwd
    assert here is not None and os.path.realpath(here) == os.path.realpath(a)
    lab.write("after", here)
    assert lab.project_of("after") == lab.project_of("before") != GLOBAL


@posix
def test_a_save_after_the_folder_is_deleted_is_never_global(
    tmp_path: Path, lab: Lab, daemon_folder: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    a = make_repo(tmp_path / "a")
    lab.write("before", a)
    _shim_in(a, monkeypatch)
    shutil.rmtree(a)
    headers = shim._forward_headers(None)
    os.chdir(daemon_folder)
    _over_http(headers)
    lab.write("after", origin.capture().cwd)
    assert lab.project_of("after") != GLOBAL


@posix
@pytest.mark.parametrize("became", ["nothing", "a repository"])
def test_a_save_after_a_scratch_folder_is_deleted_is_in_no_project_still(
    tmp_path: Path,
    lab: Lab,
    daemon_folder: Path,
    monkeypatch: pytest.MonkeyPatch,
    became: str,
) -> None:
    """A session in no project saves for every session. Once it deleted its
    folder, what it saved was kept apart and shown to none. A folder that was
    made a repository meanwhile is a project's, and stays one."""
    monkeypatch.setattr(shim, "_outside", False, raising=False)
    scratch = tmp_path / "scratch" / "deep"
    scratch.mkdir(parents=True)
    _shim_in(scratch, monkeypatch)
    lab.write("before", shim._forward_headers(None)[identity.HEADER_WORKSPACE])
    assert lab.project_of("before") == GLOBAL
    if became == "a repository":
        make_repo(scratch)
        shim._forward_headers(None)
    shutil.rmtree(tmp_path / "scratch")
    headers = shim._forward_headers(None)
    os.chdir(daemon_folder)
    _over_http(headers)
    lab.write("after", origin.capture().cwd)
    assert (lab.project_of("after") == GLOBAL) is (became == "nothing")


def test_the_shim_knows_a_project_file_by_its_name() -> None:
    from bettermemory.project_file import PROJECT_FILE_NAME

    assert f'"{PROJECT_FILE_NAME}"' in inspect.getsource(shim._in_no_project)


@posix
def test_a_shim_that_never_had_a_folder_says_so(
    tmp_path: Path, lab: Lab, daemon_folder: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    gone = tmp_path / "gone"
    gone.mkdir()
    os.chdir(gone)
    gone.rmdir()
    monkeypatch.setattr(shim, "_STARTED_IN", None, raising=False)
    headers = shim._forward_headers(None)
    os.chdir(daemon_folder)
    caller = _over_http(headers)
    assert caller.workspace.path is None
    assert origin.capture().cwd is None
    assert lab.write("lost", origin.capture().cwd).outcome == INDETERMINATE
    assert lab.project_of("lost") != GLOBAL


def test_a_folder_the_daemon_cannot_take_is_not_the_daemons_own(
    tmp_path: Path, daemon_folder: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    os.chdir(daemon_folder)
    _over_http({identity.HEADER_WORKSPACE: "/" + "x" * 5000})
    assert origin.capture().cwd is None
    monkeypatch.setattr(_handlers, "capture_origin", origin.capture)
    recorder = SimpleNamespace(worktree_root="/the/daemons/own")
    assert Recorder.worktree_for_request(recorder) is None  # type: ignore[arg-type]


@pytest.mark.parametrize("header", ["plain", "json"])
def test_a_path_longer_than_a_name_is_still_a_path(
    monkeypatch: pytest.MonkeyPatch, header: str
) -> None:
    path = "/work/" + ("caf\u00e9" if header == "json" else "cafe") + "/deep" * 200
    monkeypatch.delenv(identity.ENV_WORKSPACE, raising=False)
    with monkeypatch.context() as there:
        there.setattr(os, "getcwd", lambda: path)
        headers = shim._forward_headers(None)
    assert (identity.HEADER_WORKSPACE_JSON in headers) == (header == "json")
    wire = SimpleNamespace(request=SimpleNamespace(headers=httpx2.Headers(headers)))
    assert identity.resolve(wire, environ={}).workspace.path == path


def test_a_client_that_names_no_folder_keeps_the_labelled_fallback() -> None:
    for headers in ({}, {identity.HEADER_WORKSPACE: " "}):
        wire = SimpleNamespace(request=SimpleNamespace(headers=headers))
        workspace = identity.resolve(wire, environ={}).workspace
        assert workspace.source == identity.SOURCE_PROCESS_CWD
        assert workspace.path == os.getcwd()


def test_a_relative_workspace_is_read_from_the_clients_folder(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    (tmp_path / "sub").mkdir()
    monkeypatch.chdir(tmp_path)
    monkeypatch.setenv(identity.ENV_WORKSPACE, "sub")
    sent = shim._forward_headers(None)[identity.HEADER_WORKSPACE]
    assert os.path.isabs(sent)
    assert os.path.realpath(sent) == os.path.realpath(tmp_path / "sub")


# ---------------------------------------------------------------------------
# Joining, separating and undoing move what they name, and nothing else
# ---------------------------------------------------------------------------

_HOST = "https://h.invalid/o/"


def _declare(lab: Lab, cwd: Path, action: str, **kw: Any) -> str | None:
    """A `bettermemory project` command in the folder `cwd`."""
    checkout = lab.caller(cwd).resolution.checkout
    done = lab._declaring().declare(
        Declaration(action, "os:user", checkout=checkout, **kw)
    )
    location.forget()
    return done.project


def _brief(lab: Lab, cwd: Path) -> list[str]:
    return lab.view(cwd)[1]


def test_a_repointed_clone_joins_another_project_alone(
    tmp_path: Path, lab: Lab
) -> None:
    shop = make_repo(tmp_path / "shop", remote=_HOST + "shop.git")
    blog = make_repo(tmp_path / "blog", remote=_HOST + "blog.git")
    lab.write("shop", shop)
    lab.write("blog", blog)
    second = clone(shop, tmp_path / "shop2", url=_HOST + "shop.git")
    lab.write("second", second)
    git(second, "remote", "set-url", "origin", _HOST + "blog.git")
    asked = lab.view(second)[0]
    assert asked.outcome == ASK
    target = lab.project_of("blog")
    assert _declare(lab, second, "join", target=target) == target
    assert _brief(lab, shop) == ["shop"]
    assert _brief(lab, blog) == ["blog", "second"]
    assert _brief(lab, second) == ["blog", "second"]
    assert lab.model().pending() == []


def test_the_only_clone_of_a_project_still_takes_it_along(
    tmp_path: Path, lab: Lab
) -> None:
    shop = make_repo(tmp_path / "shop", remote=_HOST + "shop.git")
    blog = make_repo(tmp_path / "blog", remote=_HOST + "blog.git")
    lab.write("shop", shop)
    lab.write("blog", blog)
    _declare(lab, shop, "join", target=lab.project_of("blog"))
    assert _brief(lab, blog) == _brief(lab, shop) == ["blog", "shop"]


@pytest.mark.parametrize("how", ["new", "join"])
def test_a_checkout_that_leaves_takes_back_nothing_the_user_moved(
    tmp_path: Path, lab: Lab, how: str
) -> None:
    a = make_repo(tmp_path / "a", remote=_HOST + "a.git")
    b = clone(a, tmp_path / "b", url=_HOST + "a.git")
    other = make_repo(tmp_path / "other")
    third = make_repo(tmp_path / "third")
    for label in ("stays", "everywhere", "given"):
        lab.write(label, a)
    lab.write("b", b)
    lab.write("other", other)
    lab.write("third", third)
    for label, target in (("everywhere", GLOBAL), ("given", lab.project_of("other"))):
        lab._declaring().declare(
            Declaration("move", "os:user", record=lab.records[label].id, target=target)
        )
    kw = {"name": "a2"} if how == "new" else {"target": lab.project_of("third")}
    left = _declare(lab, a, how, **kw)
    assert lab.project_of("stays") == left != lab.project_of("b")
    assert lab.project_of("everywhere") == GLOBAL
    assert lab.project_of("given") == lab.project_of("other")
    assert _brief(lab, other) == ["given", "other"]


def test_a_checkout_that_leaves_twice_takes_its_own_along_twice(
    tmp_path: Path, lab: Lab
) -> None:
    a = make_repo(tmp_path / "a", remote=_HOST + "a.git")
    b = clone(a, tmp_path / "b", url=_HOST + "a.git")
    lab.write("mine", a)
    lab.write("b", b)
    first = _declare(lab, a, "new", name="a2")
    assert lab.project_of("mine") == first
    second = _declare(lab, a, "new", name="a3")
    assert lab.project_of("mine") == second != first


# ---------------------------------------------------------------------------
# A project file written above the folder, by another process
# ---------------------------------------------------------------------------


def _another_process_writes(folder: Path, *, boundary: bool) -> None:
    """`bettermemory project init` beside a running daemon, whose kept
    captures no command clears."""
    project_file.write(folder, name=folder.name, boundary=boundary)


def test_a_project_file_above_a_plain_folder_counts_at_once(
    tmp_path: Path, lab: Lab
) -> None:
    docs = tmp_path / "acme" / "docs"
    docs.mkdir(parents=True)
    other = make_repo(tmp_path / "other")
    lab.write("before", docs)
    assert lab.project_of("before") == GLOBAL
    _another_process_writes(docs.parent, boundary=True)
    lab.write("after", docs)
    assert lab.project_of("after") == lab.view(docs)[0].project != GLOBAL
    elsewhere = lab.view(other)[0]
    assert "after" not in lab.admitted(elsewhere, SEARCH_AUTO_SCOPE)
    assert "after" not in lab.admitted(elsewhere, SEARCH_UNSCOPED)


def test_a_boundary_written_above_holds_for_the_next_repository(
    tmp_path: Path, lab: Lab
) -> None:
    acme = tmp_path / "acme"
    acme.mkdir()
    app = make_repo(acme / "app")
    lab.write("app", app)
    _another_process_writes(acme, boundary=True)
    second = make_repo(acme / "app2")
    # Opened first: the walk above `acme` was read for its neighbour.
    seen = lab.write("second", second)
    assert seen.tenant is not None
    location.forget()
    assert _brief(lab, second) == ["second"]


def test_a_project_file_removed_above_counts_at_once(tmp_path: Path, lab: Lab) -> None:
    docs = tmp_path / "acme" / "docs"
    docs.mkdir(parents=True)
    _another_process_writes(docs.parent, boundary=False)
    lab.write("inside", docs)
    (docs.parent / project_file.PROJECT_FILE_NAME).unlink()
    assert lab.view(docs)[0].project == GLOBAL


def test_an_unchanged_folder_is_still_answered_from_the_kept_capture(
    tmp_path: Path, lab: Lab, monkeypatch: pytest.MonkeyPatch
) -> None:
    a = make_repo(tmp_path / "a")
    lab.view(a)
    lab.view(a)
    read: list[str] = []
    real = location._capture_uncached

    def counted(cwd: str, **kw: Any) -> location.Capture:
        read.append(cwd)
        return real(cwd, **kw)

    monkeypatch.setattr(location, "_capture_uncached", counted)
    lab.view(a)
    assert read == []


# ---------------------------------------------------------------------------
# A merge undone gives back what was written meanwhile
# ---------------------------------------------------------------------------


def test_an_undone_merge_gives_back_what_its_checkouts_wrote_meanwhile(
    tmp_path: Path, lab: Lab
) -> None:
    shop, blog = make_repo(tmp_path / "shop"), make_repo(tmp_path / "blog")
    lab.write("shop", shop)
    lab.write("blog", blog)
    ours, theirs = lab.project_of("shop"), lab.project_of("blog")
    _declare(lab, shop, "absorb", target=theirs)
    (blog / "api").mkdir()
    lab.init_file(blog / "api", "api")
    for label, folder in (
        ("feed", blog),
        ("api", blog / "api"),
        ("given", blog),
        ("till", shop),
    ):
        lab.write(label, folder)
    lab.write("note", blog, kind="episode")
    lab._declaring().declare(
        Declaration("move", "os:user", record=lab.records["given"].id, target=ours)
    )
    assert _brief(lab, blog) == ["blog", "feed", "given", "shop", "till"]
    _declare(lab, shop, "unjoin", target=theirs)
    assert _brief(lab, blog) == ["blog", "feed"]
    assert _brief(lab, blog / "api") == ["api", "blog", "feed"]
    assert _brief(lab, shop) == ["given", "shop", "till"]
    assert lab.project_of("note") == theirs


def test_a_merge_undone_under_another_merge_gives_back_as_well(
    tmp_path: Path, lab: Lab
) -> None:
    a, b, c = (make_repo(tmp_path / n) for n in "abc")
    for label, folder in (("a", a), ("b", b), ("c", c)):
        lab.write(label, folder)
    _declare(lab, b, "absorb", target=lab.project_of("a"))
    lab.write("first", a)
    _declare(lab, c, "absorb", target=lab.project_of("b"))
    lab.write("second", a)
    _declare(lab, c, "unjoin", target="P001")
    assert _brief(lab, a) == ["a", "first", "second"]
    assert _brief(lab, b) == _brief(lab, c) == ["b", "c"]


async def test_a_save_kept_apart_says_so_and_names_the_way_home(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    a = make_repo(tmp_path / "a")
    gone = tmp_path / "gone"
    server, store = _server(tmp_path / "store")
    text = "The loader reads its settings once at startup."

    async def save(folder: Path, content: str, **more: Any) -> dict[str, Any]:
        ctx = fake_ctx(headers={identity.HEADER_WORKSPACE: str(folder)})
        written: dict[str, Any] = await _call(
            server, "memory_write", content=content, scopes=["tools"], ctx=ctx, **more
        )
        return written

    try:
        there = await save(a, text)
        assert there["status"] == "committed" and "hint" not in there
        apart = await save(gone, "Backups are written to the red disk.")
        assert apart["status"] == "committed"
        assert f"bettermemory memory move {apart['id']} --project" in apart["hint"]
        # Its reply may be lost, and the same save sent again.
        again = await save(gone, "Backups are written to the red disk.")
        assert again["status"] == "duplicate"
        assert f"bettermemory memory move {apart['id']} --project" in again["hint"]
        rule = "Never commit without asking the user first."
        wide = await save(gone, rule, category="ambient", everywhere=True)
        assert wide["holds_in"] == "every project" and "hint" not in wide
    finally:
        store.close()


def test_a_prompt_from_the_deleted_folder_does_not_unseat_the_session(
    tmp_path: Path, lab: Lab
) -> None:
    main = make_repo(tmp_path / "main")
    tree = tmp_path / "tree"
    git(main, "worktree", "add", "-q", str(tree), "-b", "side")

    def prompt(folder: Path) -> Any:
        return location.resolve_hook(
            lab.store, lab.config, str(folder), None, session="s"
        )

    def saved(folder: Path) -> str:
        caller = location.resolve_caller(
            lab.store, lab.config, str(folder), session="s"
        )
        with lab.store.batch():
            return caller.home().project

    stood = prompt(tree)
    assert stood.project == prompt(main).project != GLOBAL
    prompt(tree)
    git(main, "worktree", "remove", "--force", str(tree))
    assert prompt(tree).outcome == INDETERMINATE
    assert saved(tree) == stood.project
    # Gone on to a folder outside any project, the session stands nowhere.
    plain = tmp_path / "plain"
    plain.mkdir()
    assert prompt(plain).project == GLOBAL
    assert saved(tree) != stood.project


# A known checkout that cannot be read for a while
# ---------------------------------------------------------------------------


def _worktree_of_a_moved_main(tmp_path: Path, lab: Lab) -> tuple[Path, Path]:
    main = make_repo(tmp_path / "main")
    lab.write("main", main)
    tree = tmp_path / "tree"
    git(main, "worktree", "add", "-q", str(tree), "-b", "side")
    lab.view(tree)
    return tree, move(main, tmp_path / "moved")


def test_a_save_in_a_worktree_whose_main_folder_moved_is_never_global(
    tmp_path: Path, lab: Lab
) -> None:
    tree, moved = _worktree_of_a_moved_main(tmp_path, lab)
    other = make_repo(tmp_path / "other")
    seen = lab.view(tree, session="s")[0]
    assert seen.outcome == INDETERMINATE and seen.lines
    lab.write("meanwhile", tree, session="s")
    assert lab.project_of("meanwhile") != GLOBAL
    assert lab.admitted(lab.view(other)[0], SEARCH_AUTO_SCOPE) == []
    git(moved, "worktree", "repair", str(tree))
    # The session that wrote it goes on where it is readable again.
    assert lab.view(tree, session="s")[1] == ["main", "meanwhile"]


def test_a_folder_below_a_checkout_with_an_empty_head_is_not_outside(
    tmp_path: Path, lab: Lab
) -> None:
    a = make_repo(tmp_path / "a")
    lab.write("before", a / "src")
    head = a / ".git" / "HEAD"
    was = head.read_text()
    head.write_text("")
    lab.write("meanwhile", a / "src", session="s")
    assert lab.project_of("meanwhile") != GLOBAL
    head.write_text(was)
    lab.view(a / "src", session="s")
    assert _brief(lab, a) == ["before", "meanwhile"]


def test_an_unreadable_repository_inside_another_is_not_the_other_ones(
    tmp_path: Path, lab: Lab
) -> None:
    """Git walks past the inner one's empty HEAD to the outer repository, and
    a note saved there counted as the outer project's."""
    outer = make_repo(tmp_path / "outer")
    lab.write("outer", outer)
    inner = make_repo(outer / "vendor" / "inner")
    lab.write("inner", inner, session="t")
    head = inner / ".git" / "HEAD"
    was = head.read_text()
    head.write_text("")
    location.forget()
    assert _brief(lab, inner / "src") == []
    lab.write("meanwhile", inner / "src", session="t")
    assert lab.project_of("meanwhile") != lab.project_of("outer")
    assert _brief(lab, outer) == _brief(lab, outer / "vendor") == ["outer"]
    head.write_text(was)
    location.forget()
    lab.view(inner / "src", session="t")
    assert _brief(lab, inner) == ["inner", "meanwhile"]


def test_merge_marks_in_a_folder_projects_file_do_not_open_it(
    tmp_path: Path, lab: Lab
) -> None:
    plain = tmp_path / "plain"
    plain.mkdir()
    lab.init_file(plain, "plain")
    lab.write("before", plain)
    file = plain / project_file.PROJECT_FILE_NAME
    was = file.read_text()
    file.write_text("<<<<<<< HEAD\n" + was)
    res = lab.write("meanwhile", plain, session="s")
    assert any(project_file.PROJECT_FILE_NAME in line for line in res.lines)
    assert lab.project_of("meanwhile") != GLOBAL
    file.write_text(was)
    lab.view(plain, session="s")
    assert _brief(lab, plain) == ["before", "meanwhile"]


def test_a_folder_that_is_no_checkout_any_more_is_outside(
    tmp_path: Path, lab: Lab
) -> None:
    """One whose `.git` names a git directory that is gone is not told apart
    from a worktree of a repository that moved, so it is no folder outside."""
    a = make_repo(tmp_path / "a")
    lab.write("before", a)
    remove(a / ".git")
    assert lab.view(a)[0].project == GLOBAL
    b = tmp_path / "b"
    b.mkdir()
    (b / ".git").write_text(f"gitdir: {tmp_path / 'nowhere'}\n")
    assert lab.view(b)[0].outcome == INDETERMINATE


def test_a_git_shell_and_a_file_without_its_table_are_no_damage(
    tmp_path: Path, lab: Lab
) -> None:
    a = make_repo(tmp_path / "a")
    lab.write("repository", a)
    remove(a / ".git")
    (a / ".git" / "objects").mkdir(parents=True)
    assert lab.view(a)[0].project == GLOBAL

    plain = tmp_path / "plain"
    plain.mkdir()
    lab.init_file(plain, "plain")
    lab.write("folder", plain)
    file = plain / project_file.PROJECT_FILE_NAME
    file.write_text("# no project any more\n[tool]\nname = 'x'\n")
    assert lab.view(plain)[0].project == GLOBAL
    file.write_text("")
    assert lab.view(plain)[0].outcome == INDETERMINATE


async def test_a_save_in_a_worktree_whose_main_clone_is_deleted_is_told_of(
    tmp_path: Path,
) -> None:
    main, tree = make_repo(tmp_path / "main"), tmp_path / "tree"
    git(main, "worktree", "add", "-q", str(tree), "-b", "side")
    server, store = _server(tmp_path / "store")

    async def save(content: str) -> dict[str, Any]:
        ctx = fake_ctx(headers={identity.HEADER_WORKSPACE: str(tree)})
        written: dict[str, Any] = await _call(
            server, "memory_write", content=content, scopes=["tools"], ctx=ctx
        )
        return written

    try:
        assert "hint" not in await save("The loader reads its settings at startup.")
        remove(main)
        apart = await save("Backups are written to the red disk.")
        assert apart["status"] == "committed"
        assert f"bettermemory memory move {apart['id']} --project" in apart["hint"]
    finally:
        store.close()
