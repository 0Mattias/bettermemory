"""Fixtures: the client's side of the health proof
(``daemon_proof_client.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/daemon_proof.rs``. This pins
`_daemon_client`'s `PROOF_REPLY_CAP`, `proves`, `Identified` (with
`foreign`), `identify`, and the lines `_warn_unreplaceable` and
`_warn_foreign` log.

A state and a reply are written as their ``json.dumps`` text (ASCII, so a
lone surrogate is an escape, and ``Infinity`` and ``NaN`` as `json`
spells them), which `json.loads` reads back to an equal value. A raise is
``{"raise": class}``, and a KeyError adds ``"key"``. A state or an
answer that is not a dict raises what the reference raises over it:
TypeError at ``state[key]``, AttributeError at ``answer.get``. Rows by ``k``:

- ``proves``: ``state``, ``answer``, ``nonce``; ``r`` the bool.
- ``identify``: ``state``, ``t`` (the timeout's ``repr``, absent for the
  default), ``p`` (what the scripted `health` does: ``{"a": answer}``
  with null for None, or ``{"raise": class}``); ``call`` the arguments
  `health` was called with (``[str(port), repr(timeout)]``, null where it
  was not called; its nonce is always the header's); ``r`` ``{"answered", "ours", "foreign"}``,
  where ``answered`` says the `Identified`'s answer is the scripted reply
  itself (else it is None).
  `secrets.token_hex` answers the header's ``nonce`` for the 16 bytes
  ``random`` (hex) and is called once with 16.
- ``unreplaceable`` and ``foreign``: ``state``; ``r`` the logged line
  (`logging`'s ``msg % args``) as ``{"line": text}`` (`_common.text_field`).

Not gated: no answer follows the Python release, Unicode or the host
(the digits and spaces `int()` reads here are in every release's tables).
"""

from __future__ import annotations

import inspect
import json
import logging
import secrets
from collections.abc import Iterator
from typing import Any
from unittest import mock

from bettermemory import _daemon_client as dc

from ._common import jsonl, text_field

RANDOM = bytes(range(0, 256, 17))
NONCE = RANDOM.hex()
TOKEN = "t0k3n-abcdef"


def _raised(e: BaseException) -> dict[str, Any]:
    out: dict[str, Any] = {"raise": type(e).__name__}
    if isinstance(e, KeyError):
        out["key"] = e.args[0]
    return out


def _js(value: Any) -> str:
    text = json.dumps(value)
    assert repr(json.loads(text)) == repr(value)
    return text


def _proof(token: Any, nonce: str = NONCE) -> str:
    return dc.health_proof(str(token), nonce)


# Values that are not a dict, as a state or an answer.
NOT_DICTS: list[Any] = [3, "proof", [1], None]

TOKENS: list[Any] = [
    TOKEN,
    "",
    "töken-ü",
    "tok\udc80en",
    "😀",
    12345,
    -(2**70),
    1.5,
    1e100,
    True,
    None,
    [1, "a", None],
    {"k": [1.0, False]},
]


def _proves_cases() -> Iterator[tuple[Any, Any, str]]:
    state = {"token": TOKEN}
    good = _proof(TOKEN)
    for token in TOKENS:
        s = {"token": token}
        yield s, {"status": "ok", "proof": _proof(token)}, NONCE
        yield s, {"status": "ok", "proof": _proof(TOKEN + "x")}, NONCE
    wrong = [
        None,
        1,
        1.0,
        True,
        [good],
        {"p": good},
        "",
        good[:-1],
        good + " ",
        " " + good,
        good.upper(),
        good[:-1] + "é",
        good[:-1] + "\udc80",
        "\udc80" * 64,
        "?" * 64,
        good + "\x00",
        "é" * 32,
    ]
    for proof in wrong:
        yield state, {"status": "ok", "proof": proof}, NONCE
    # No proof: never ours, whatever pid and store the reply repeats.
    full = {**state, "pid": 1, "store": "/s"}
    yield full, {"status": "ok", "pid": 1, "store": "/s"}, NONCE
    yield state, {}, NONCE
    # The token is read only once the proof is a str.
    yield {}, {"status": "ok"}, NONCE
    yield {}, {"proof": None}, NONCE
    yield {}, {"proof": good}, NONCE
    yield {"token": TOKEN}, {"proof": 5}, "ñ"
    # Nonces: any ASCII text is MACed; a non-ASCII one raises.
    for nonce in ("", "zz", "0" * 200, "a b"):
        yield state, {"proof": _proof(TOKEN, nonce)}, nonce
    yield state, {"proof": good}, "ñ"
    yield {}, {"proof": good}, "ñ"
    # A state that is not a dict raises TypeError at `state["token"]`, once
    # the proof is a str; an answer that is not a dict raises
    # AttributeError at `answer.get`, before the state is read.
    for odd in NOT_DICTS:
        yield odd, {"proof": good}, NONCE
        yield odd, {"proof": None}, NONCE
        yield state, odd, NONCE
        yield 3, odd, NONCE
    yield state, [["proof", good]], NONCE


PORTS: list[Any] = [
    8080,
    0,
    -1,
    65536,
    2**63,
    2**64 + 1,
    10**50,
    "8080",
    " 8080\n",
    "　 8080 ",
    "+8080",
    "-0",
    "8_080",
    "8__080",
    "_8080",
    "8080_",
    "٨٠٨٠",
    "８０",
    "8080.0",
    "0x1f",
    "",
    " ",
    "1e3",
    8080.9,
    -0.5,
    1e20,
    float("inf"),
    float("-inf"),
    float("nan"),
    True,
    False,
    None,
    [8080],
    {"p": 1},
]


def _identify_cases() -> Iterator[dict[str, Any]]:
    base = {"token": TOKEN, "pid": 1, "port": 8080, "store": "/s"}
    good = {"status": "ok", "pid": 1, "proof": _proof(TOKEN)}
    for port in PORTS:
        yield {"state": {"port": port}, "p": {"a": None}}
    yield {"state": {k: v for k, v in base.items() if k != "port"}, "p": {"a": None}}
    answers: list[Any] = [
        None,
        good,
        {"status": "ok"},
        {"status": "ok", "pid": 1, "store": "/s"},
        {"status": "ok", "proof": _proof(TOKEN + "x")},
        {"status": "ok", "proof": 7},
    ]
    for answer in answers:
        yield {"state": base, "p": {"a": answer}}
        no_token = {k: v for k, v in base.items() if k != "token"}
        yield {"state": no_token, "p": {"a": answer}}
    yield {"state": base, "p": {"raise": "OverflowError"}}
    yield {"state": {**base, "port": 2**63}, "p": {"raise": "OverflowError"}}
    for t in (0.0, 2.5, 1e-9):
        yield {"state": base, "t": t, "p": {"a": good}}
    for odd in NOT_DICTS:
        yield {"state": odd, "p": {"a": None}}
        if odd is not None:
            yield {"state": base, "p": {"a": odd}}


def _identify(case: dict[str, Any]) -> dict[str, Any]:
    calls: list[Any] = []
    draws: list[int] = []

    def token_hex(n: int) -> str:
        draws.append(n)
        return NONCE

    def health(port: int, *, timeout: float = 1.0, nonce: str | None = None) -> Any:
        assert type(port) is int
        assert nonce == NONCE
        calls.append([str(port), repr(timeout)])
        if "raise" in case["p"]:
            raise {"OverflowError": OverflowError}[case["p"]["raise"]]("scripted")
        return case["p"]["a"]

    kw = {"timeout": case["t"]} if "t" in case else {}
    with (
        mock.patch.object(secrets, "token_hex", token_hex),
        mock.patch.object(dc, "health", health),
    ):
        try:
            got = dc.identify(case["state"], **kw)
            answered = got.answer is not None
            assert not answered or got.answer is case["p"]["a"]
            r: dict[str, Any] = {
                "answered": answered,
                "ours": got.ours,
                "foreign": got.foreign,
            }
        except Exception as e:
            r = _raised(e)
    assert draws == [16]
    assert len(calls) <= 1
    row: dict[str, Any] = {
        "k": "identify",
        "state": _js(case["state"]),
        "p": (
            case["p"]
            if "raise" in case["p"]
            else {"a": None if case["p"]["a"] is None else _js(case["p"]["a"])}
        ),
        "call": calls[0] if calls else None,
        "r": r,
    }
    if "t" in case:
        row["t"] = repr(case["t"])
    return row


def _warn_states() -> Iterator[Any]:
    base = {"pid": 4242, "port": 8080, "store": "/srv/store.db"}
    for proof in ({}, {dc.PROOF_STATE_KEY: 1}, {dc.PROOF_STATE_KEY: None}):
        yield {**base, **proof}
    for pid in ("4242", 2**64, 1e300, None, True, [1, 2], {"a": "b"}, "%s %d %%"):
        yield {**base, "pid": pid, dc.PROOF_STATE_KEY: 1}
    for port in ("x", 8080.5, True):
        yield {**base, "port": port}
    for store in ("st\u00f6re \u2603", "st\udcffore", "line\nbreak", None):
        yield {**base, "store": store, dc.PROOF_STATE_KEY: 1}
    for missing in (
        ["pid"],
        ["store"],
        ["port"],
        ["pid", "port"],
        ["store", "port"],
        ["pid", "store"],
    ):
        state = {k: v for k, v in base.items() if k not in missing}
        yield state
        yield {**state, dc.PROOF_STATE_KEY: 1}
    yield {}
    yield from NOT_DICTS


def _warn(which: str, state: Any) -> dict[str, Any]:
    fn = dc._warn_unreplaceable if which == "unreplaceable" else dc._warn_foreign
    logger = logging.getLogger(dc.__name__)
    lines: list[str] = []

    class Grab(logging.Handler):
        def emit(self, record: logging.LogRecord) -> None:
            assert record.levelno == logging.WARNING
            lines.append(record.getMessage())

    grab = Grab()
    old = (logger.propagate, logger.level)
    logger.addHandler(grab)
    logger.propagate = False
    logger.setLevel(logging.WARNING)
    try:
        fn(state)
        assert len(lines) == 1
        r: dict[str, Any] = text_field("line", lines[0])
    except (KeyError, TypeError) as e:
        assert not lines
        r = _raised(e)
    finally:
        logger.removeHandler(grab)
        logger.propagate, logger.level = old
    return {"k": which, "state": _js(state), "r": r}


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = []
    for state, answer, nonce in _proves_cases():
        try:
            r: Any = dc.proves(state, answer, nonce)
        except Exception as e:
            r = _raised(e)
        rows.append(
            {
                "k": "proves",
                "state": _js(state),
                "answer": _js(answer),
                "nonce": nonce,
                "r": r,
            }
        )
    rows.extend(_identify(case) for case in _identify_cases())
    for state in _warn_states():
        rows.append(_warn("unreplaceable", state))
        rows.append(_warn("foreign", state))
    header = {
        "fixture": "daemon_proof_client",
        "cases": len(rows),
        "proof_reply_cap": dc.PROOF_REPLY_CAP,
        "random": RANDOM.hex(),
        "nonce": NONCE,
        "default_timeout": repr(
            inspect.signature(dc.identify).parameters["timeout"].default
        ),
    }
    return {"daemon_proof_client.jsonl": jsonl([header, *rows])}
