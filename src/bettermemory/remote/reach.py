"""What one connection may see and change.

The service decides this from the token of each call, never from what the call
says. A connection reaches the memories of no project and those of the projects
it was given (`Access.code`) or made itself, reads so many different ones a
day, and changes only what came through a connection: what the user's own
computers saved is read here and changed there.
"""

from __future__ import annotations

from collections.abc import Callable, Iterable, Sequence
from contextvars import ContextVar
from dataclasses import dataclass, field

from ..models import Memory
from ..store import Store
from .places import Places, UnknownProject, folded

__all__ = ["CURRENT", "PRINCIPAL", "Reach", "Spent", "came_through"]

#: What the attested principal of a connection's memory begins with.
PRINCIPAL = "connection:"


class Spent(ValueError):
    """A connection that read as many memories today as it may."""


def came_through(memory: Memory) -> bool:
    """Whether a connection saved `memory`."""
    actor = memory.actor
    return actor is not None and (actor.principal or "").startswith(PRINCIPAL)


@dataclass
class Reach:
    """A connection for the length of one call."""

    name: str
    #: The projects it was given, folded; None for every one.
    projects: frozenset[str] | None = None
    #: Counts the memories a reply shows; returns whether they are within the
    #: day's limit.
    count: Callable[[Sequence[str]], bool] = field(default=lambda _ids: True)
    #: Counts a change; returns whether it is within the day's limit.
    change: Callable[[], bool] = field(default=lambda: True)
    #: Keeps a project this connection made as one it reaches.
    give: Callable[[str], None] = field(default=lambda _name: None)

    def has(self, project: str | None) -> bool:
        return (
            project is None or self.projects is None or folded(project) in self.projects
        )

    def seen(self, places: Places, store: Store, ids: Iterable[str]) -> list[str]:
        """Those of `ids` it reaches, in order."""
        wanted = list(ids)
        if self.projects is None:
            return wanted
        of = places.of(store, wanted)
        return [i for i in wanted if self.has(of.get(i))]

    def show(self, ids: Sequence[str]) -> None:
        """Count `ids` as read, or raise once the day's limit is passed."""
        if not self.count(ids):
            raise Spent(
                "this connection has read as many memories today as it may, so it "
                "reads no more until tomorrow. Tell the user: if that is a surprise, "
                "somebody else may be using it, and `bettermemory remote disconnect "
                f"{self.name}` on the computer that runs the memory ends it"
            )

    def write(self) -> None:
        """Count a change, or raise once the day's limit is passed."""
        if not self.change():
            raise Spent(
                "this connection has saved and changed as much today as it may. "
                "Nothing was saved; it can write again tomorrow"
            )

    def project(self, name: str | None, held: Sequence[str], *, make: bool) -> None:
        """Raise when `name` is a project it does not reach. One the store does
        not hold yet (`held`, its projects) it may make, and then reaches."""
        if name is None or not name.strip() or self.has(name):
            return
        if not make or folded(name) in map(folded, held):
            raise UnknownProject(name)
        self.give(name)
        self.projects = (self.projects or frozenset()) | {folded(name)}


CURRENT: ContextVar[Reach | None] = ContextVar("bettermemory_reach", default=None)
