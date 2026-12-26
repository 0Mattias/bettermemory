"""Where a remote call stands: a folder of the server's own for each project.

Everything in bettermemory that asks "whose memory is this?" asks it of a
folder. An app on the web or a phone has none; it names a project. So the
server keeps one folder for each name, with a project file in it, and a call
that names the project stands there. A call that names none stands in a folder
of no project, where what is saved holds everywhere.

A name the store knows already, from a computer that syncs with it, is that
project: the folder joins it.
"""

from __future__ import annotations

import re
import threading
import unicodedata
from collections.abc import Sequence
from pathlib import Path
from typing import TYPE_CHECKING

from .. import location, project_file
from ..declare import declaring_model
from ..membership import GLOBAL, Declaration

if TYPE_CHECKING:
    from ..config import Config
    from ..membership import Membership
    from ..store import Store

__all__ = ["MAX_NAME", "Places", "UnknownProject", "folded"]

MAX_NAME = 80
_PRINCIPAL = "remote"


class UnknownProject(ValueError):
    """A read named a project the store does not hold."""


def folded(name: str) -> str:
    """`name` for comparing: its letters and digits, without case, accents
    and what stands between them, so "Better Memory" is "bettermemory"."""
    plain = unicodedata.normalize("NFKD", name).casefold()
    return "".join(c for c in plain if c.isalnum())


def _folder_name(name: str) -> str:
    plain = unicodedata.normalize("NFKD", name).encode("ascii", "ignore").decode()
    return re.sub(r"[^a-z0-9]+", "-", plain.casefold()).strip("-")[:40] or "project"


class Places:
    """The folders under `base`, one for each project a remote call named."""

    def __init__(self, base: Path, config: Config) -> None:
        self.base = base
        self.config = config
        self.outside = base / "everywhere"
        self._lock = threading.Lock()
        self.outside.mkdir(mode=0o700, parents=True, exist_ok=True)

    def check(self, store: Store) -> None:
        """Raise when the folder of no project lies in one, as it does when
        the store's directory is inside a repository."""
        found = location.resolve_here(
            store, self.config, str(self.outside), session=None
        )
        if found.project not in (None, GLOBAL):
            raise ValueError(
                f"{self.base} lies inside a project, so nothing saved here could "
                "hold everywhere; keep the store in a directory outside any repository"
            )

    def names(self, store: Store) -> list[str]:
        """The projects the store holds, by name."""
        model = self._model(store)
        found = {
            p.name
            for p in model.projects()
            if p.id != GLOBAL and model.canonical(p.id) == p.id and p.name
        }
        return sorted(found, key=str.casefold)

    def of(self, store: Store, ids: Sequence[str]) -> dict[str, str]:
        """The name of the project each memory of `ids` belongs to, for those
        that belong to one."""
        model = self._model(store)
        out: dict[str, str] = {}
        for memory_id in ids:
            home = model.home(memory_id)
            if home is not None and home.project not in (None, GLOBAL):
                project = model.canonical(home.project) or home.project
                out[memory_id] = model.project(project).name or project
        return out

    def folder(self, store: Store, name: str | None, *, make: bool) -> Path:
        """The folder a call that names `name` stands in. With `make`, a name
        nobody used yet becomes a project; without, it is refused."""
        if name is None or not name.strip():
            return self.outside
        name = " ".join(name.split())
        if len(name) > MAX_NAME or not folded(name):
            raise ValueError(
                f"a project's name has letters or digits and at most {MAX_NAME} characters"
            )
        with self._lock:
            here = self._kept().get(folded(name))
            if here is not None:
                return here
            known = self._known(store, name)
            if known is None and not make:
                raise UnknownProject(name)
            return self._made(store, name, known)

    def _kept(self) -> dict[str, Path]:
        out: dict[str, Path] = {}
        for path in sorted(
            (self.base / "projects").glob(f"*/{project_file.PROJECT_FILE_NAME}")
        ):
            read = project_file.parse(path)
            if isinstance(read, project_file.ProjectFile):
                out.setdefault(folded(read.name), path.parent)
        return out

    def _known(self, store: Store, name: str) -> str | None:
        """The project of that name a computer brought, its merges followed.
        Of several, none: which one is meant can't be told from here."""
        model = self._model(store)
        ids = {
            model.canonical(p.id) or p.id
            for p in model.projects()
            if p.id != GLOBAL and folded(p.name or "") == folded(name)
        }
        return ids.pop() if len(ids) == 1 else None

    def _made(self, store: Store, name: str, known: str | None) -> Path:
        base = self.base / "projects" / _folder_name(name)
        folder, n = base, 2
        while folder.exists():
            folder, n = base.with_name(f"{base.name}-{n}"), n + 1
        folder.mkdir(mode=0o700, parents=True)
        written = project_file.write(folder, name=name)
        location.forget(str(folder))
        found = location.resolve_here(store, self.config, str(folder), session=None)
        if found.checkout is None:
            raise ValueError(f"the project {name!r} could not be made")
        model = self._model(store)
        model.declare(
            Declaration(
                "init",
                _PRINCIPAL,
                checkout=found.checkout,
                file_id=written.id,
                name=name,
                directory=str(folder),
            )
        )
        if known is not None:
            model.declare(
                Declaration("join", _PRINCIPAL, checkout=found.checkout, target=known)
            )
        location.forget(str(folder))
        return folder

    def _model(self, store: Store) -> Membership:
        return declaring_model(store, self.config)
