"""A ``projects:<name>`` scope holds lower-case letters, digits and hyphens;
a project's name may hold more. Which projects such a scope names."""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path

import pytest

from bettermemory.membership import (
    PROMPT_RECALL,
    SESSION_BRIEF,
    Resolution,
    admitted,
)
from bettermemory.models import Confidence, Memory, Source, generate_ulid
from bettermemory.store import RecordHome

from .test_membership_model import _NOW, World


@pytest.fixture
def seen(tmp_path: Path) -> Iterator[World]:
    made = World(tmp_path)
    yield made
    made.store.close()


def _shown(world: World, scope: str, at: Resolution) -> bool:
    """Whether a memory of no project with `scope` comes up by itself there."""
    rid = generate_ulid()
    world.store.put_memory(
        Memory(
            id=rid,
            created=_NOW,
            updated=_NOW,
            scopes=[scope],
            confidence=Confidence.HIGH,
            source=Source.EXPLICIT,
            body="Always squash\n",
        ),
        home=RecordHome("global", None, "test"),
    )
    home = world.model.home(rid)
    assert home is not None
    told = {admitted(surface, home, at) for surface in (SESSION_BRIEF, PROMPT_RECALL)}
    assert len(told) == 1
    return told.pop()


@pytest.mark.parametrize(
    ("folder", "scope"),
    [
        ("data_pipeline", "projects:data-pipeline"),
        ("My App.io", "projects:my-app-io"),
        (".dotfiles", "projects:dotfiles"),
        ("plain-name", "projects:plain-name"),
    ],
)
def test_a_scope_names_a_project_whose_name_it_cannot_spell(
    seen: World, folder: str, scope: str
) -> None:
    """A scope holds lower-case letters, digits and hyphens. A rule scoped to
    a project with another mark in its name came up in no session at all."""
    here = seen.see(seen.repo(f"/w/{folder}"))
    other = seen.see(seen.repo("/w/pipeline"))
    assert _shown(seen, scope, here)
    assert not _shown(seen, scope, other)


@pytest.mark.parametrize("folder", ["fooé", "foo_bar", "my.foo"])
def test_a_scope_names_no_project_its_name_is_only_part_of(
    seen: World, folder: str
) -> None:
    here = seen.see(seen.repo(f"/w/{folder}"))
    assert not _shown(seen, "projects:foo", here)
