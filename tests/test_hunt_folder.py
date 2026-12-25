"""Which project a save lands in when its folder changes under a session."""

from __future__ import annotations

import os
import shutil
from collections.abc import Iterator
from pathlib import Path
from types import SimpleNamespace

import httpx2
import pytest

from bettermemory import _handlers, identity, location, origin, shim
from bettermemory.events import Recorder
from bettermemory.membership import (
    ASK,
    GLOBAL,
    INDETERMINATE,
    Declaration,
)

from .test_membership_resolution import (
    Lab,
    clone,
    git,
    lab,
    lab_of,
    make_repo,
    neutral_git,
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


def _declare(lab: Lab, cwd: Path, action: str, **kw: str | None) -> str | None:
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
