"""What a search and `memory_show` say of the files a memory names.

Each case runs the real server in a real repository (`Shop`): what is there
is not called missing, what is gone is not passed over, and where nobody can
tell, the reply says so.
"""

from __future__ import annotations

import asyncio
import shutil
from pathlib import Path
from typing import Any

import pytest

from bettermemory import verify_anchoring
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
        assert "src/pool.py" in shown["reason"]
