"""Step 2's verdict in native/tools/parity.py: which set-asides fail it.

In step 2 the fixtures were made here, so the platform gate is shut: a
class (i) case is never set aside, and a class (iii) case only under one
of its class (ii) gates (CI run 48389309464 failed the Linux and Windows
shards 2/4 over ``pyhttp_platform.jsonl``, gated on the Python release and
the platform, whose generator declines under every release but 3.13.13).
"""

from __future__ import annotations

import importlib.util
from pathlib import Path
from types import ModuleType
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
PARITY = ROOT / "native" / "tools" / "parity.py"


def _parity() -> ModuleType:
    spec = importlib.util.spec_from_file_location("native_parity_tool", PARITY)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _record(cls: str, set_aside: int, gates_open: list[str]) -> dict[str, Any]:
    return {
        "test": f"t_{cls}",
        "file": f"f_{cls}.jsonl",
        "class": cls,
        "compared": 1,
        "set_aside": set_aside,
        "why": "; ".join(gates_open) if set_aside else None,
        "gates_open": gates_open,
    }


PYTHON = "files from Python 3.13.18, the port reproduces 3.13.13"


def _failures(record: dict[str, Any]) -> list[str]:
    log = {(record["test"], record["file"]): record}
    failures: list[str] = _parity().step2_set_aside_failures(log)
    return failures


def test_a_class_iii_case_set_aside_under_its_python_gate_passes() -> None:
    assert _failures(_record("iii", 1, [PYTHON])) == []


def test_a_class_iii_case_set_aside_with_no_gate_open_fails() -> None:
    (failure,) = _failures(_record("iii", 1, []))
    assert "class (iii)" in failure


def test_a_class_i_case_set_aside_fails() -> None:
    (failure,) = _failures(_record("i", 2, []))
    assert "set aside 2 class (i)" in failure


def test_a_class_ii_case_set_aside_passes() -> None:
    assert _failures(_record("ii", 3, [PYTHON])) == []


def test_nothing_set_aside_passes_whatever_the_class() -> None:
    for cls in ("i", "ii", "iii"):
        assert _failures(_record(cls, 0, [])) == []
