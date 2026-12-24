"""`bench/daemon/latency.brief_shape` counts the items under the labels of
the brief as `brief_text` prints it, after the lead lines."""

from __future__ import annotations

import importlib.util
import sys
from pathlib import Path
from typing import Any

from bettermemory.brief_text import Item, lay_out

_RUNNER = Path(__file__).resolve().parents[1] / "bench" / "daemon" / "latency.py"


def _shape(stdout: str) -> dict[str, Any]:
    spec = importlib.util.spec_from_file_location("bench_daemon_brief", _RUNNER)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules["bench_daemon_brief"] = module
    spec.loader.exec_module(module)
    shape: dict[str, Any] = module.brief_shape(
        [{"stdout": stdout, "ids": ["x"], "chars": len(stdout)}]
    )
    return shape


def _item(i: int) -> Item:
    return Item(id=f"01ID{i:022d}", text=f"record {i} body\nand its second line")


def test_the_counts_come_from_the_items_under_each_label() -> None:
    text = lay_out([_item(0)], [_item(1)], [_item(2)], [_item(3), _item(4)]).text()
    shape = _shape("bettermemory: a membership lead line\n" + text)
    assert (shape["first_in_force"], shape["first_recent"]) == (2, 3)


def test_a_brief_with_one_list_counts_zero_for_the_other() -> None:
    text = lay_out([], [], [], [_item(0), _item(1), _item(2)]).text()
    shape = _shape(text)
    assert (shape["first_in_force"], shape["first_recent"]) == (0, 3)
    assert _shape("")["first_in_force"] == 0
