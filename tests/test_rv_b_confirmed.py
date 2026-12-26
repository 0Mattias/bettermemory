"""The user confirms a memory from the web on one device, while the other, which
has not heard of it, does something else."""

from __future__ import annotations

import pytest

from .test_rv_b_clash import seen
from .test_rv_b_devices import BIN, Dev, Many, made

__all__ = ["made"]
pytestmark = pytest.mark.skipif(not BIN, reason="RVB_BIN names no program")


def W(i, links=(), client="c", waits=False):
    return dict(op="write", i=i, home="demo", client=client, waits=waits, links=list(links))


@pytest.mark.parametrize("caller", [0, 1])
@pytest.mark.parametrize("what", ["nothing", "forgets the old", "removes the old", "a scope",
                                  "forgets another link"])
async def test_a_confirmation_stands(made, monkeypatch, caller, what) -> None:
    base, places = made
    devs = [Dev(base / "base" / f"d{i}", places, monkeypatch) for i in range(2)]
    run = Many(devs, base / "home", "c")
    run.check_reply = lambda *a: None  # type: ignore[method-assign]
    run.sit(0)
    for op in (W(0), W(1), W(2, [0], waits=True)):
        await run.do(op)
    run.meet(0, 1)
    await run.do(dict(op="confirm", i=2))
    assert seen(run, 0)["demo"] == {"0": False, "1": True, "2": True}
    run.sit(1)
    if what == "forgets the old":
        await run.do(dict(op="forget", i=0))
    elif what == "removes the old":
        await run.do(dict(op="remove", i=0))
    elif what == "a scope":
        await run.tool("memory_update", id=run.ids[2], scopes=["tools", "ops"])
    elif what == "forgets another link":
        await run.do(dict(op="forget", i=1))
    run.meet(caller, 1 - caller)
    run.meet(0, 1)
    shown = [seen(run, i)["demo"] for i in range(2)]
    print(what, caller, shown)
    assert shown[0]["2"] and shown[1]["2"], "what the user confirmed waits again"


@pytest.mark.parametrize("caller", [0, 1])
@pytest.mark.parametrize("synced_between", [False, True])
@pytest.mark.parametrize("order", ["confirm, forget", "forget, confirm"])
async def test_confirmed_and_the_old_one_forgotten(
    made, monkeypatch, caller, synced_between, order
) -> None:
    """The user does both on one device, and nothing on the other: Farid's is right,
    and Dmitri's may go. The other one hears of it, and nobody changed anything
    there: Farid's is confirmed on both."""
    base, places = made
    devs = [Dev(base / "base" / f"d{i}", places, monkeypatch) for i in range(2)]
    run = Many(devs, base / "home", "c")
    run.check_reply = lambda *a: None  # type: ignore[method-assign]
    run.sit(0)
    for op in (W(0), W(2, [0], waits=True)):
        await run.do(op)
    run.meet(0, 1)
    run.sit(0)
    acts = [dict(op="confirm", i=2), dict(op="forget", i=0)]
    for op in acts if order.startswith("confirm") else acts[::-1]:
        await run.do(op)
        if synced_between:
            run.meet(caller, 1 - caller)
            run.sit(0)
    assert seen(run, 0)["demo"] == {"2": True}
    run.meet(caller, 1 - caller)
    run.meet(0, 1)
    shown = [seen(run, i)["demo"] for i in range(2)]
    print(order, synced_between, caller, shown)
    assert shown == [{"2": True}] * 2


@pytest.mark.parametrize("caller", [0, 1])
async def test_confirmed_over_two_and_one_forgotten(made, monkeypatch, caller) -> None:
    """The same, where the confirmed one replaced a second fact, that is kept."""
    base, places = made
    devs = [Dev(base / "base" / f"d{i}", places, monkeypatch) for i in range(2)]
    run = Many(devs, base / "home", "c")
    run.check_reply = lambda *a: None  # type: ignore[method-assign]
    run.sit(0)
    for op in (W(0), W(1), W(2, [0, 1], waits=True)):
        await run.do(op)
    run.meet(0, 1)
    run.sit(0)
    await run.do(dict(op="confirm", i=2))
    await run.do(dict(op="forget", i=0))
    assert seen(run, 0)["demo"] == {"1": False, "2": True}
    run.meet(caller, 1 - caller)
    shown = [seen(run, i)["demo"] for i in range(2)]
    print(caller, shown)
    assert shown == [{"1": False, "2": True}] * 2
