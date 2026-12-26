"""Two devices whose clocks are hours apart (`RVB_CLOCK`, preloaded)."""

from __future__ import annotations

import pytest

from . import test_rv_b_devices as D
from .test_rv_b_clash import seen
from .test_rv_b_devices import BIN, Dev, Many, made

__all__ = ["made"]
pytestmark = pytest.mark.skipif(not BIN or D._shim is None, reason="RVB_BIN and RVB_CLOCK")


def W(i, links=(), client="c", waits=False):
    return dict(op="write", i=i, home="demo", client=client, waits=waits, links=list(links))


@pytest.mark.parametrize("ahead", [0, 18000, -18000])
@pytest.mark.parametrize("how", ["remove", "forget"])
async def test_undone_after_what_replaced_it_went_elsewhere(made, monkeypatch, ahead, how) -> None:
    """Dmitri <- hermes's <- Farid. The other device, whose clock is `ahead`, removes
    Farid's. Here hermes is undone after that: Farid's had replaced hermes's, and
    through it Dmitri, who stays outdated on both."""
    base, places = made
    devs = [Dev(base / "base" / f"d{i}", places, monkeypatch, [0, ahead][i]) for i in range(2)]
    run = Many(devs, base / "home", "c")
    run.check_reply = lambda *a: None  # type: ignore[method-assign]
    run.sit(0)
    for op in (W(0), W(1, [0], "a"), W(2, [1])):
        await run.do(op)
    run.meet(0, 1)
    run.sit(1)
    await run.do(dict(op=how, i=2))
    run.meet(0, 1)
    assert seen(run, 0)["demo"] == {"0": False, "1": False}
    run.sit(0)
    await run.do(dict(op="undo", client="a"))
    here = seen(run, 0)["demo"]
    run.meet(0, 1)
    print(ahead, how, here, seen(run, 0)["demo"], seen(run, 1)["demo"])
    D._shim.rv_set_offset(0)
    assert here == {"0": False}
