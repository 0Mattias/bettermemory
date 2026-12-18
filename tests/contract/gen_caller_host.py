"""Fixtures: a caller's resolution over one host, end to end
(``caller_host_posix.jsonl``).

The native build reads it in
``native/crates/bettermemory-core/src/membership/hands.rs``
(`resolve_caller_on`).

Every case of `gen_location_steps` that is not a ``gap`` row, its tree
written in a fresh scratch folder ``@`` under the same host (the patches
of that generator: the git on PATH as data, no pin records, the ceiling,
the host name, the token's randomness, the remotes), resolved by
`location._caller` instead of captured alone: the capture goes through
the process's cache, the model is the reference's own over the recording
store of `gen_membership_resolve` with no rows, and the model reads the
machine itself (the project files, the tokens, the declared folders).
The machine ``M1`` is given and already recorded for the store, the
liveness of a path answers ``live``, and the policy's ``write_token`` is
the case's.

A row is the steps row (``t``, ``cwd``, ``write_token``, ``declined``,
``remotes``, ``token_file``) with ``a`` the answer: ``{"o": resolution,
"calls": the store's calls in order}``, or ``{"raise": text, "calls":
...}`` where the capture raised (no call is made then). The resolution is
`gen_membership_folder._resolution`. Paths are relative to ``@``; every
value that follows the disk or the clock (a device, an inode, a birth, a
stamp, a time) is written ``#`` where it is not None.
"""

from __future__ import annotations

import os
import shutil
import tempfile
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import location
from bettermemory import membership as mm
from bettermemory.machine import MachineFacts, MachineIdentity

from . import gen_location_steps as steps
from ._common import jsonl
from .gen_membership_folder import _resolution
from .gen_membership_resolve import _WiredStub

STORE = "/s/store.db"

#: The columns and payload fields that follow the disk or the clock.
VOLATILE = frozenset(
    {
        "object_device",
        "object_inode",
        "object_birth",
        "common_device",
        "common_inode",
        "common_birth",
        "stamps_json",
        "minted",
        "registered",
        "first_seen",
        "last_seen",
    }
)


def _scrub(v: Any, base: str) -> Any:
    if isinstance(v, str):
        return v.replace(base, "@")
    if isinstance(v, (list, tuple)):
        return [_scrub(x, base) for x in v]
    if isinstance(v, dict):
        return {
            k: "#" if k in VOLATILE and x is not None else _scrub(x, base)
            for k, x in v.items()
        }
    return v


def _act(case: dict[str, Any]) -> Any:
    def act(cwd: str, lab: Any) -> dict[str, Any]:
        stub = _WiredStub({}, [])
        stub.fail = None
        stub.outer = False
        stub.path = STORE  # type: ignore[attr-defined]
        location._clear_cache()
        location._clear_machine()
        location._RECORDED.add((STORE, "M1"))
        identity = MachineIdentity(
            id="M1",
            facts=MachineFacts(hardware=None, hostname=None, id_file=None),
            predecessor=None,
            minted=False,
            cloned=False,
            facts_updated=False,
            recorded=None,
        )
        policy = SimpleNamespace(
            write_token=case.get("write_token", False), strict=False
        )
        config = SimpleNamespace(membership=policy)
        out: dict[str, Any]
        try:
            with (
                mock.patch.object(mm, "path_liveness", lambda k, v: "live"),
                mock.patch.object(
                    mm, "path_liveness_many", lambda pairs: ["live" for _ in pairs]
                ),
            ):
                got = location._caller(
                    stub,  # type: ignore[arg-type]
                    config,  # type: ignore[arg-type]
                    cwd,
                    session=None,
                    identity=identity,
                    budget=1.0,
                    stand=None,
                )
            out = {"o": _scrub(_resolution(got.resolution), lab.base)}
        except ValueError as exc:
            out = {"raise": f"{type(exc).__name__}: {exc}"}
        finally:
            location._clear_cache()
            location._clear_machine()
        out["calls"] = _scrub(stub.log, lab.base)
        return out

    return act


def generate() -> dict[str, bytes]:
    rows = []
    for case in steps._cases():
        if case.get("gap"):
            continue
        top = os.path.realpath(tempfile.mkdtemp())
        try:
            rows.append(steps._run(case, top, _act(case)))
        finally:
            for d, _, _ in os.walk(top):
                os.chmod(d, 0o755)
            shutil.rmtree(top)
    return {
        "caller_host_posix.jsonl": jsonl(
            [steps._header("caller_host_posix", rows), *rows]
        )
    }
