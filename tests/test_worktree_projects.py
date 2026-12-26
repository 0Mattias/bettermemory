"""Which project a worktree inside its main checkout belongs to, and which
it never does (ENG-441, the review of PR 45).

A project file at the main checkout's root is the repository's own, whoever
meets it first: the main checkout, a linked worktree inside it, or another
repository nested in it. Reading it from the worktree must join the two
checkouts and nothing else. Each layout here is walked in every order its
folders can first be seen in, and what each folder's sessions are shown is
the same at the end of all of them.

The layouts are the ones that broke: a bare repository cloned as ``.git``
taken for a main checkout, a worktree split off with ``project new``, and a
nested repository seen first.
"""

from __future__ import annotations

import dataclasses
import itertools
import shutil
import subprocess
from collections.abc import Iterable, Mapping
from pathlib import Path

import pytest

from bettermemory import location, project_file
from bettermemory.config import Config, StorageConfig
from bettermemory.location import capture, resolve_caller
from bettermemory.location_git import Capture
from bettermemory.membership import Membership, Resolution
from bettermemory.membership_declare import _join_checkout, _split
from bettermemory.membership_records import SEARCH_AUTO_SCOPE, ObjectKey, admitted
from bettermemory.store import Store

from .test_membership_anchoring import _remove
from .test_membership_security import _git

pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")

_REMOTE = "https://example.com/x/app.git"


class _World:
    """One store and the folders of a layout, by name."""

    def __init__(self, tmp_path: Path, store_dir: Path) -> None:
        self.root = tmp_path / "w"
        self.root.mkdir()
        self.store = Store(store_dir)
        self.config = Config(storage=StorageConfig(directory=str(store_dir)))
        self.at: dict[str, Path] = {}

    def repository(self, name: str, path: Path) -> Path:
        path.mkdir(parents=True)
        _git(path, "init", "-q", "-b", "main")
        (path / "README").write_text(f"{name}\n", encoding="utf-8")
        _git(path, "add", "README")
        _git(path, "commit", "-q", "-m", name)
        self.at[name] = path
        return path

    def clone(self, name: str, source: Path, *args: str) -> Path:
        path = self.root / name
        _git(self.root, "clone", "-q", *args, str(source), str(path))
        self.at[name] = path
        return path

    def worktree(self, name: str, of: Path, path: Path) -> Path:
        _git(of, "worktree", "add", "-q", "-b", name, str(path))
        self.at[name] = path
        return path

    @property
    def model(self) -> Membership:
        return Membership(self.store, location.process_machine().id)

    def stand(self, name: str) -> Resolution:
        """A new session's resolution in the folder `name`."""
        location.forget()
        return resolve_caller(self.store, self.config, str(self.at[name])).resolution

    def split(self, name: str) -> str:
        """`project new` in the folder `name`; the project it makes."""
        model, here = self.model, self.stand(name)
        assert here.checkout is not None
        with model._call():
            return _split(model, model.checkout(here.checkout), name, "a test")

    def shown(self, order: Iterable[str]) -> dict[str, set[str]]:
        """Each folder stood in once, in `order`; then a memory saved in
        each, and whose memories a search in each is shown."""
        for name in order:
            self.stand(name)
        saved: dict[str, str] = {}
        for name, path in self.at.items():
            location.forget()
            caller = resolve_caller(self.store, self.config, str(path))
            saved[name] = self.store.write(
                content=f"Written in {name}.",
                scopes=["tools"],
                origin=None,
                home=caller.home(),
            ).id
        homes = self.model.homes(list(saved.values()))
        return {
            name: {
                other
                for other, record in saved.items()
                if admitted(SEARCH_AUTO_SCOPE, homes[record], here)
            }
            for name, here in ((n, self.stand(n)) for n in self.at)
        }


@pytest.fixture
def world(tmp_path: Path, memory_dir: Path) -> _World:
    return _World(tmp_path, memory_dir)


def _orders(*names: str) -> list[tuple[str, ...]]:
    return list(itertools.permutations(names))


def _nested(world: _World, *, committed: bool = False) -> None:
    """A repository with a file at its root, a linked worktree and an
    unrelated repository inside it."""
    app = world.repository("app", world.root / "app")
    if not committed:
        world.worktree("side", app, app / ".claude" / "worktrees" / "side")
    project_file.write(app, name="app")
    if committed:
        _git(app, "add", "bettermemory.toml")
        _git(app, "commit", "-q", "-m", "project file")
        world.worktree("side", app, app / ".claude" / "worktrees" / "side")
    world.repository("lib", app / "lib")


#: What each folder of `_nested` is shown: the two checkouts share one
#: project, and the file is a workspace's to the repository nested there.
_SHARED: Mapping[str, set[str]] = {
    "app": {"app", "side"},
    "side": {"app", "side"},
    "lib": {"app", "side", "lib"},
}


@pytest.mark.parametrize("order", _orders("app", "side", "lib"))
@pytest.mark.parametrize("committed", [False, True])
def test_a_worktree_and_its_main_checkout_are_one_project_in_every_order(
    world: _World, order: tuple[str, ...], committed: bool
) -> None:
    """Problems 4 and 5 of the review: the nested repository seen first took
    the file for a workspace's, which the main checkout then joined and the
    worktree did not. What the nested one is shown is its workspace's, from
    either checkout."""
    _nested(world, committed=committed)
    assert world.shown(order) == _SHARED
    assert world.model.pending() == []


def _bare_layout(world: _World) -> None:
    """A bare repository cloned as ``proj/.git``, its worktree and an
    unrelated repository beside it, and a file in ``proj``."""
    source = world.repository("source", world.root / "source")
    del world.at["source"]
    proj = world.root / "proj"
    _git(world.root, "clone", "-q", "--bare", str(source), str(proj / ".git"))
    world.worktree("feat", proj, proj / "feat")
    world.repository("tools", proj / "tools")
    project_file.write(proj, name="proj")


@pytest.mark.parametrize("order", _orders("feat", "tools"))
def test_a_bare_repositorys_folder_is_no_main_checkout(
    world: _World, order: tuple[str, ...]
) -> None:
    """Problem 2: the file beside a bare ``.git`` is a workspace's, so the
    worktree's memories are not the unrelated repository's."""
    _bare_layout(world)
    assert world.shown(order) == {"feat": {"feat"}, "tools": {"tools"}}


def _has_main_tree(where: Path) -> bool:
    location.forget()
    return capture(str(where), write_token=False).main_tree


def test_the_capture_reads_whether_there_is_a_main_tree(world: _World) -> None:
    """As git reads the common directory's config: a bare one has none, and
    a ``core.worktree`` elsewhere moves it."""
    app = world.repository("app", world.root / "app")
    side = world.worktree("side", app, app / "side")
    assert _has_main_tree(side)
    assert not _has_main_tree(app)
    _git(app, "config", "core.bare", "true")
    assert not _has_main_tree(side)
    _git(app, "config", "core.bare", "false")
    assert _has_main_tree(side)
    subprocess.run(
        ["git", "config", "-f", str(app / ".git" / "config"), "core.worktree", "/w"],
        check=True,
    )
    assert not _has_main_tree(side)


def test_the_token_says_a_main_tree_only_where_there_is_one(world: _World) -> None:
    """A client from before the field says nothing, which reads as none: the
    file above its worktree is then a workspace's, as it was."""
    app = world.repository("app", world.root / "app")
    side = world.worktree("side", app, app / "side")
    location.forget()
    seen = capture(str(side), write_token=False)
    token = seen.to_token()
    assert token["main_tree"] is True
    back = Capture.from_token(token)
    assert back is not None and back.main_tree
    del token["main_tree"]
    older = Capture.from_token(token)
    assert older is not None and not older.main_tree
    location.forget()
    assert "main_tree" not in capture(str(app), write_token=False).to_token()


@pytest.mark.parametrize("seen", [("side", "lib"), ("lib", "side"), ("app", "side")])
@pytest.mark.parametrize("main_known", [True, False])
def test_a_split_off_worktree_does_not_take_the_main_checkouts_file(
    world: _World, seen: tuple[str, ...], main_known: bool
) -> None:
    """Problem 3: `project new` in the worktree, then a file at the main
    root met from it first. The file is the main checkout's: a repository
    nested there is never shown what the split-off worktree saved, the main
    checkout is asked nothing, and a new clone of the file joins it."""
    app = world.repository("app", world.root / "app")
    side = world.worktree("side", app, app / "side")
    beside = world.worktree("beside", app, world.root / "beside")
    assert side != beside
    world.stand("app" if main_known else "beside")
    split = world.split("side")
    world.repository("lib", app / "lib")
    project_file.write(app, name="app")
    if seen[0] == "lib":
        # The nested repository first makes the file a workspace's, which
        # the known main checkout asks about: nothing crosses meanwhile.
        shown = world.shown(seen)
        assert shown["lib"] & {"side", "beside"} == set()
        assert "side" not in shown["app"]
        return
    shown = world.shown(seen)
    assert world.stand("side").project == split
    assert "side" not in shown["lib"] | shown["app"] | shown["beside"]
    assert world.model.pending() == []
    assert not shown["side"] & {"app", "beside"}
    if main_known:
        # Where only the two worktrees are known, in two projects, neither
        # is taken for the main checkout's and the file waits for it.
        assert shown["app"] == {"app", "beside"}


@pytest.mark.parametrize("first", ["part", "side"])
def test_a_sub_projects_folder_is_no_workspace_to_a_worktree_in_it(
    world: _World, first: str
) -> None:
    """A worktree kept inside a sub-project's folder is a checkout of the
    whole repository."""
    app = world.repository("app", world.root / "app")
    project_file.write(app, name="app")
    part = app / "part"
    part.mkdir()
    project_file.write(part, name="part")
    world.at["part"] = part
    world.worktree("side", app, part / "side")
    shown = world.shown([first])
    assert world.stand("side").project == world.stand("app").project
    assert shown["side"] == shown["app"] == shown["part"] == {"app", "part", "side"}


@pytest.mark.parametrize("others", [(), ("s2",), ("beside",)])
@pytest.mark.parametrize("filed", ["kept", "committed", "none"])
def test_a_main_checkout_never_follows_a_worktree_split_off(
    world: _World, filed: str, others: tuple[str, ...]
) -> None:
    """The worktree is seen first and split off with `project new`; the
    main checkout, seen after it, is not in the project it left for, and
    neither reads the other. Their other worktrees stay with the main
    checkout."""
    app = world.repository("app", world.root / "app")
    if filed != "none":
        project_file.write(app, name="app")
    if filed == "committed":
        _git(app, "add", "bettermemory.toml")
        _git(app, "commit", "-q", "-m", "project file")
    world.worktree("side", app, app / ".claude" / "worktrees" / "side")
    for name in others:
        where = app if name == "s2" else world.root
        world.worktree(name, app, where / name)
    for name in ("side", *others):
        world.stand(name)
    split = world.split("side")
    late = world.worktree("late", app, app / "late")
    assert late.is_dir()
    shown = world.shown(["app", "late"])
    assert world.stand("side").project == split
    assert "side" not in shown["app"]
    assert shown["side"] == {"side"}
    if others or filed != "none":
        assert shown["app"] == {"app", "late", *others}


@pytest.mark.parametrize("order", _orders("app", "side"))
@pytest.mark.parametrize("which", ["app", "side"])
@pytest.mark.parametrize("before", [False, True])
def test_a_split_holds_both_ways_with_a_file_at_the_main_root(
    world: _World,
    order: tuple[str, ...],
    which: str,
    before: bool,
) -> None:
    """A file at the main root, there before `project new` or added after
    it, is no workspace that puts the main checkout's memories back in
    front of the worktree split from it, or from which it was split."""
    app = world.repository("app", world.root / "app")
    world.worktree("side", app, app / ".claude" / "worktrees" / "side")
    if before:
        project_file.write(app, name="app")
    for name in order:
        world.stand(name)
    world.split(which)
    if not before:
        project_file.write(app, name="app")
    assert world.shown(order) == {"app": {"app"}, "side": {"side"}}


@pytest.mark.parametrize("order", _orders("app", "side"))
def test_a_copied_project_file_shows_the_worktree_nothing(
    world: _World, order: tuple[str, ...]
) -> None:
    """An unrelated repository started with a copy of another's file: the
    main checkout is asked and shown nothing of the other's, and neither is
    the worktree inside it."""
    tmpl = world.repository("tmpl", world.root / "tmpl")
    project_file.write(tmpl, name="tmpl")
    world.stand("tmpl")
    app = world.repository("app", world.root / "app")
    world.worktree("side", app, app / ".claude" / "worktrees" / "side")
    shutil.copy(tmpl / "bettermemory.toml", app)
    assert world.shown(order) == {
        "tmpl": {"tmpl"},
        "app": {"app", "side"},
        "side": {"app", "side"},
    }


def _as_before(monkeypatch: pytest.MonkeyPatch) -> pytest.MonkeyPatch:
    """A client from before ENG-441 took no file for the main checkout's."""
    monkeypatch.setattr(location, "has_main_tree", lambda _git: False)
    return monkeypatch


def test_a_store_split_before_keeps_what_the_worktree_was_shown(
    world: _World, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The two projects an earlier client made of one repository stay two:
    the worktree reads the main checkout's as it did, until `project new`
    says they are apart."""
    app = world.repository("app", world.root / "app")
    world.worktree("side", app, app / ".claude" / "worktrees" / "side")
    project_file.write(app, name="app")
    with monkeypatch.context() as before:
        _as_before(before)
        world.stand("side")
        world.stand("app")
    assert world.stand("side").project != world.stand("app").project
    assert world.shown([]) == {"app": {"app"}, "side": {"app", "side"}}
    world.split("side")
    assert world.shown([])["side"] == {"side"}


def test_a_store_from_before_shows_a_worktree_its_own_memories(
    world: _World, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A worktree an earlier client put in a sub-project, as in a
    workspace, still reads what it saved."""
    app = world.repository("app", world.root / "app")
    project_file.write(app, name="app")
    part = app / "part"
    part.mkdir()
    project_file.write(part, name="part")
    world.worktree("side", app, part / "side")
    with monkeypatch.context() as before:
        _as_before(before)
        world.stand("side")
    assert "side" in world.shown(["side", "app"])["side"]


@pytest.mark.parametrize("order", _orders("app", "side", "beside"))
def test_a_repository_at_anothers_old_path_is_not_that_one(
    world: _World, order: tuple[str, ...]
) -> None:
    """An unrelated repository started where another stood, with a copy of
    its file: the path and the file are the other's, and the project it began
    is not this one's, whichever checkout is seen first."""
    old = world.repository("old", world.root / "app")
    project_file.write(old, name="old")
    world.stand("old")
    world.at["old"] = old.rename(world.root / "moved")
    world.stand("old")
    app = world.repository("app", world.root / "app")
    shutil.copy(world.at["old"] / "bettermemory.toml", app)
    world.worktree("side", app, app / ".claude" / "worktrees" / "side")
    world.worktree("beside", app, world.root / "beside")
    shown = world.shown(order)
    assert shown.pop("old") == {"old"}
    assert all("old" not in held for held in shown.values())
    assert shown["side"] == {"app", "side", "beside"}


@pytest.mark.parametrize("split", ["app", "one"])
@pytest.mark.parametrize("order", _orders("app", "two"))
def test_a_deleted_repositorys_inode_number_joins_nothing(
    world: _World,
    monkeypatch: pytest.MonkeyPatch,
    split: str,
    order: tuple[str, ...],
) -> None:
    """Where the file system says no birth time, a new repository can be
    given a deleted one's inode number: `project new` in one of its
    checkouts leaves the others nowhere near the deleted one's project."""
    monkeypatch.setattr(location, "REPORT_BIRTH", False)
    gone = world.repository("gone", world.root / "gone")
    home = world.stand("gone")
    assert home.checkout is not None
    app = world.repository("app", world.root / "app")
    world.worktree("one", app, world.root / "one")
    world.worktree("two", app, world.root / "two")
    at = capture(str(app), write_token=False).object_key
    assert at is not None
    model = world.model
    with model._call():
        key = ObjectKey(at[0], at[1], None)
        was = dataclasses.replace(
            model.checkout(home.checkout), object_key=key, common_object_key=key
        )
        model._put_checkout(was)
    _remove(gone)
    del world.at["gone"]
    world.stand(split)
    world.split(split)
    for name in (*order, "one"):
        assert world.stand(name).project != home.project


def test_a_new_worktree_joins_the_one_an_earlier_client_knew(
    world: _World, monkeypatch: pytest.MonkeyPatch
) -> None:
    """An earlier client knew the repository by one worktree inside it only:
    the next worktree inside it is with that one, as it was, and reads the
    main checkout's."""
    app = world.repository("app", world.root / "app")
    project_file.write(app, name="app")
    for name in ("one", "two"):
        world.worktree(name, app, app / name)
    with monkeypatch.context() as before:
        _as_before(before)
        world.stand("one")
    shown = world.shown(["two", "app"])
    assert shown["one"] == shown["two"] == {"app", "one", "two"}


def _joined(world: _World, name: str, other: str) -> None:
    """`project join` in the folder `name`, to the project of `other`."""
    model, here, there = world.model, world.stand(name), world.stand(other)
    assert here.checkout is not None and there.project is not None
    with model._call():
        _join_checkout(model, model.checkout(here.checkout), there.project, by="a test")


@pytest.mark.parametrize("join", ["app", "one"])
def test_a_join_taken_back_brings_no_new_worktree_along(
    world: _World, join: str
) -> None:
    """A repository joined to another, and its main checkout split off
    again: a worktree added later goes with the main checkout, and not where
    an older worktree of the repository stayed."""
    lib = world.repository("lib", world.root / "lib")
    project_file.write(lib, name="lib")
    app = world.repository("app", world.root / "app")
    if join == "app":
        world.stand("app")
    world.worktree("one", app, world.root / "one")
    _joined(world, join, "lib")
    world.stand("one")
    world.split("app")
    world.worktree("two", app, world.root / "two")
    shown = world.shown(["two"])
    assert shown["app"] == shown["two"] == {"app", "two"}
    assert shown["lib"] == {"lib", "one"}


@pytest.mark.parametrize("filed", [False, True])
@pytest.mark.parametrize("split_first", [False, True])
@pytest.mark.parametrize(("split", "joined"), [("one", "two"), ("two", "one")])
def test_a_main_checkout_never_follows_a_worktree_into_another_repository(
    world: _World, split: str, joined: str, split_first: bool, filed: bool
) -> None:
    """The main checkout is first used after one worktree was split off and
    another joined to an unrelated repository: it is in the project its
    repository began in, or with the one split off where that project went
    into the other repository's (joined last)."""
    world.repository("lib", world.root / "lib")
    app = world.repository("app", world.root / "app")
    if filed:
        project_file.write(app, name="app")
        _git(app, "add", "bettermemory.toml")
        _git(app, "commit", "-q", "-m", "file")
    for name in ("one", "two"):
        world.worktree(name, app, world.root / name)
        world.stand(name)
    if split_first:
        world.split(split)
    _joined(world, joined, "lib")
    if not split_first:
        world.split(split)
    shown = world.shown(["app"])
    assert shown["app"] == ({"app", split} if split_first else {"app"})
    assert shown["lib"] == {"lib", joined}


def test_a_worktree_goes_with_its_main_checkout_whatever_its_file_says(
    world: _World,
) -> None:
    """The main checkout moved on to a project of its own: a worktree from a
    commit that still carries the old file is with it, though another
    repository is what the old project has left."""
    app = world.repository("app", world.root / "app")
    project_file.write(app, name="app")
    _git(app, "add", "bettermemory.toml")
    _git(app, "commit", "-q", "-m", "project file")
    world.repository("lib", world.root / "lib")
    world.stand("app")
    _joined(world, "lib", "app")
    world.split("app")
    world.worktree("side", app, world.root / "side")
    shown = world.shown(["side"])
    assert shown == {"app": {"app", "side"}, "side": {"app", "side"}, "lib": {"lib"}}


@pytest.mark.parametrize("order", _orders("one", "two"))
def test_a_worktree_joined_elsewhere_takes_no_other_along(
    world: _World, order: tuple[str, ...]
) -> None:
    """One of two known worktrees joined to another repository: the main
    checkout and a new worktree go with the one that stayed, whichever of
    the two was used first."""
    world.repository("other", world.root / "other")
    app = world.repository("app", world.root / "app")
    for name in ("one", "two"):
        world.worktree(name, app, world.root / name)
    for name in order:
        world.stand(name)
    _joined(world, "one", "other")
    world.worktree("new", app, world.root / "new")
    shown = world.shown(["app", "new"])
    assert shown["app"] == shown["new"] == shown["two"] == {"app", "two", "new"}
    assert shown["other"] == shown["one"] == {"other", "one"}


@pytest.mark.parametrize("split", ["one", "two"])
def test_a_new_worktree_goes_with_the_file_and_not_a_split(
    world: _World, split: str
) -> None:
    """A nested repository first, then two worktrees, one of them split off,
    the main checkout not used yet: a new worktree is with the other."""
    app = world.repository("app", world.root / "app")
    project_file.write(app, name="app")
    world.repository("lib", app / "lib")
    for name in ("one", "two"):
        world.worktree(name, app, app / name)
    for name in ("lib", "one", "two"):
        world.stand(name)
    world.split(split)
    world.worktree("new", app, app / "new")
    shown = world.shown(["new", "app"])
    kept = "two" if split == "one" else "one"
    assert shown[split] == {split}
    assert shown["app"] == shown["new"] == {"app", "new", kept}


def _saved(world: _World, name: str) -> str:
    """A memory written in the folder `name`."""
    location.forget()
    caller = resolve_caller(world.store, world.config, str(world.at[name]))
    return world.store.write(
        content="Written before.", scopes=["tools"], origin=None, home=caller.home()
    ).id


def _sees(world: _World, name: str, record: str) -> bool:
    home = world.model.homes([record])[record]
    return admitted(SEARCH_AUTO_SCOPE, home, world.stand(name))


@pytest.mark.parametrize("known", ["app", "tree", "both"])
def test_a_clone_made_again_in_its_place_keeps_the_memories(
    world: _World, known: str
) -> None:
    """Cloned again at the deleted checkout's path, or around the path of a
    worktree that was in it, with its first project file. Another clone in
    that project reads on too."""
    around = world.root / "in"
    around.mkdir()
    app = world.repository("app", around / "app")
    if known != "tree":
        world.stand("app")
    if known != "app":
        world.worktree("tree", app, app / ".wt" / "tree")
        world.stand("tree")
        del world.at["tree"]
    if known == "tree":
        del world.at["app"]
    else:
        assert _saved(world, "app")
    _git(world.root, "clone", "-q", str(app), str(around / "other"))
    world.at["other"] = around / "other"
    world.stand("other")
    world.at["app"] = app
    record = _saved(world, "other")
    theirs = world.stand("other").project
    fresh = world.root / "fresh"
    _git(world.root, "clone", "-q", str(app), str(fresh))
    _remove(app)
    fresh.rename(app)
    project_file.write(app, name="app")
    _git(app, "add", "bettermemory.toml")
    _git(app, "commit", "-q", "-m", "file")
    world.stand("app")
    assert _sees(world, "other", record)
    shown = world.shown([])
    assert "other" in shown["other"] and "app" in shown["app"]
    if known != "tree":
        assert world.stand("app").project == theirs
        assert _sees(world, "app", record)


def _cloned_in_place(world: _World, app: Path, of: Path, url: str) -> None:
    """A clone of the repository at `of` put at `app`, with its first
    project file."""
    fresh = world.root / "fresh"
    _git(world.root, "clone", "-q", str(of), str(fresh))
    if of == app:
        _remove(app)
    fresh.rename(app)
    _git(app, "remote", "set-url", "origin", url)
    project_file.write(app, name="app")
    _git(app, "add", "bettermemory.toml")
    _git(app, "commit", "-q", "-m", "file")


_URL = "https://x.test/app.git"


@pytest.mark.parametrize("known", ["app", "beside"])
@pytest.mark.parametrize("first", ["app", "beside"])
def test_a_clone_made_again_with_a_worktree_beside_it(
    world: _World, known: str, first: str
) -> None:
    """The main folder is the repository's, whichever of its checkouts is
    used first, so the clone keeps the memories of the one deleted there,
    where that was only ever used from a worktree beside it too."""
    app = world.repository("app", world.root / "app")
    _git(app, "remote", "add", "origin", _URL)
    if known == "beside":
        world.at = {}
        world.worktree("old", app, world.root / "old")
    record = _saved(world, "old" if known == "beside" else "app")
    world.stand("old" if known == "beside" else "app")
    _cloned_in_place(world, app, app, _URL)
    shutil.rmtree(world.root / "old", ignore_errors=True)
    world.at = {"app": app}
    world.worktree("beside", app, world.root / "beside")
    world.stand(first)
    assert _sees(world, "app", record) and _sees(world, "beside", record)


@pytest.mark.parametrize("first", ["app", "outer"])
def test_a_repository_moved_below_another_keeps_its_memories(
    world: _World, first: str
) -> None:
    """A repository moved one folder down, a new one around it at its old
    path: that path is gone, and the repository is inside, where it reads its workspace's memories beside its own."""
    app = world.repository("app", world.root / "app")
    world.shown(["app"])
    record = _saved(world, "app")
    app.rename(world.root / "moved")
    outer = world.repository("outer", world.root / "app")
    project_file.write(outer, name="outer")
    (world.root / "moved").rename(outer / "app")
    world.at["app"] = outer / "app"
    world.stand(first)
    assert _sees(world, "app", record)
    assert world.shown([]) == {"app": {"app", "outer"}, "outer": {"outer"}}


def test_a_join_undone_leaves_the_main_checkout_with_its_worktree(
    world: _World,
) -> None:
    """The only checkout known, a worktree, joined to an unrelated project
    and split off again: the repository's own project went into that one, so
    the main checkout goes with its worktree."""
    world.repository("else", world.root / "else")
    app = world.repository("app", world.root / "app")
    project_file.write(app, name="app")
    _git(app, "add", "bettermemory.toml")
    _git(app, "commit", "-q", "-m", "file")
    world.worktree("tree", app, world.root / "tree")
    other, k = world.stand("else").project, world.stand("tree").checkout
    model = world.model
    assert k is not None and other is not None
    with model._call():
        _join_checkout(model, model.checkout(k), other, by="a test")
    world.split("tree")
    assert world.stand("app").project == world.stand("tree").project != other
