"""A checkout moved and then restored at the path it had before."""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path

import pytest

from bettermemory import project_file
from bettermemory.membership import Declaration
from bettermemory.membership_records import _norm

from .test_membership_model import World


@pytest.fixture
def seen(tmp_path: Path) -> Iterator[World]:
    made = World(tmp_path)
    yield made
    made.store.close()


def test_a_checkout_put_back_at_an_earlier_path_stands_there_at_once(
    seen: World,
) -> None:
    """Moved, then restored where it was. It was read at the path it had
    left until the next prompt, so `project init` could not say where the
    folder stood."""
    app = seen.repo("/w/app", remote="example.invalid/acme/app")
    first = seen.see(app)
    seen.move(app, "/w/moved")
    seen.see(app)
    back = seen.copy(app, "/w/app")
    seen.delete(app)
    again = seen.see(back)
    assert (again.checkout, again.rule.split(":")[0]) == (first.checkout, "rekeyed")
    k = seen.model.checkout(str(again.checkout))
    assert k.newest_view is not None and k.newest_view.path == _norm("/w/app")
    assert seen.model.below_root(k, "/w/app") is False
    seen.model.declare(
        Declaration(
            "init",
            "os:tester",
            checkout=k.id,
            file_id=project_file.mint_id(),
            directory="/w/app",
        )
    )
