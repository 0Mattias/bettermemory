"""What the files say about the memories a hook is about to show.

`memory_show` and the search say that a file a memory names is gone or that a
declared claim no longer holds. The session brief and the prompt's pointers
put a memory in front of the model without either call, so `no_longer_so`
asks the same two questions of the few they print: the anchored path report
(`verify_anchoring.detect_path_drift`, of which only the misses that count
against a memory everywhere else are taken) and the claims
(`verdict.claims_gone_false`). It reads files and starts no git process, and
it stops after `CHECK_SECONDS`: what was not asked by then is shown as it is.
"""

from __future__ import annotations

import logging
import time
from collections.abc import Sequence
from typing import TYPE_CHECKING

from .models import Memory

if TYPE_CHECKING:
    from .admission import Admission
    from .verify_anchoring import Anchoring

log = logging.getLogger("bettermemory.recall")

__all__ = ["CHECKED_MOST", "CHECK_SECONDS", "no_longer_so"]

#: The time one brief or one prompt gives to its memories' files, and how
#: many memories it asks about: more than a full brief prints.
CHECK_SECONDS = 0.3
CHECKED_MOST = 80
#: The most characters of what is said of one memory.
_SAID_CHARS = 160


def _said(gone: Sequence[str], untrue: Sequence[str]) -> str:
    """The one thing to say: the first claim that is false, else the first
    file that is gone, and how many more there are."""
    first = untrue[0] if untrue else f"{gone[0]} is gone"
    first = " ".join(first.split())
    if len(first) > _SAID_CHARS:
        first = first[: _SAID_CHARS - 1].rstrip() + "…"
    more = len(untrue) + len(gone) - 1
    return f"{first}, and {more} more" if more else first


def _log_unread(exc: Exception) -> None:
    log.warning(
        "files of the shown memories were not read: %s: %s",
        exc.__class__.__name__,
        exc,
    )


def no_longer_so(memories: Sequence[Memory], admission: Admission) -> dict[str, str]:
    """For each of `memories` whose files say so, what is no longer as it
    says, in a few words. Asked in order, until the time is up; a memory
    whose files cannot be read is left out, as is one that fails."""
    from .verify_anchoring import Anchoring

    if admission.model is None or not memories:
        return {}
    until = time.monotonic() + CHECK_SECONDS
    asked = list(memories[:CHECKED_MOST])
    out: dict[str, str] = {}
    failed: list[Exception] = []
    try:
        anchoring = Anchoring(admission.model, admission.caller)
        anchoring.prime([memory.id for memory in asked])
    except Exception as exc:  # noqa: BLE001 - what is shown does not wait on this
        _log_unread(exc)
        return {}
    for memory in asked:
        if time.monotonic() > until:
            break
        try:
            said = _against(memory, anchoring)
        except Exception as exc:  # noqa: BLE001 - nor on this
            failed.append(exc)
            continue
        if said:
            out[memory.id] = said
    if failed:
        _log_unread(failed[0])
    return out


def _against(memory: Memory, anchoring: Anchoring) -> str:
    """What the files say against one memory, "" for nothing."""
    from .attestation_paths import absent_paths, record_paths
    from .commit_anchors import relative_under
    from .verdict import claims_gone_false
    from .verify_anchoring import detect_path_drift

    origin = memory.origin
    root = origin.worktree_root if origin else None
    anchor = anchoring.for_record(
        memory.id, origin_root=root, origin_cwd=origin.cwd if origin else None
    )
    drift = detect_path_drift(
        memory.body,
        verified_paths=record_paths(memory),
        absent_paths=absent_paths(memory),
        worktree_root=root if anchor is None else None,
        anchor=anchor,
    )
    false = claims_gone_false([memory], anchoring=anchoring)
    untrue = [found.said for found in false.get(memory.id, [])]
    named = " ".join(untrue)
    at = (anchor.root if anchor is not None else root) or ""
    gone = [
        path
        for missing in drift.claim_anchored_missing
        if (path := relative_under(missing, at) or missing) not in named
    ]
    return _said(gone, untrue) if gone or untrue else ""
