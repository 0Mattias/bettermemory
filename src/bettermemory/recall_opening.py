"""The prompt hook's whole answer: the opening its session missed, then the
prompt recall.

A session's rules reach it through one hook, SessionStart. When that hook
gets no answer in its time (a daemon that starts slowly, one busy with
other sessions' openings, a store another process holds), Claude Code goes
on without them, and nothing asks again. The log and the state know: a
SessionStart that was answered leaves its mark (`RecallState.was_opened`).
So the first prompt of a session without one is answered with the session
brief as a startup prints it, and then with its own pointers. A failure
here costs the prompt nothing: the next one tries again.

This module lives apart from `recall.py` to keep each module under the
package's 2,000-line bound (ENG-96).
"""

from __future__ import annotations

import logging
from collections.abc import Mapping
from dataclasses import replace
from pathlib import Path
from typing import Any

from . import recall as _recall
from .config import Config
from .events import hook_body
from .models import utcnow
from .recall import HookResult
from .recall_state import DEFAULT_HARNESS, RecallState
from .store import Store


log = logging.getLogger("bettermemory.recall")

__all__ = ["missed_opening", "prompt_hook"]


def missed_opening(
    *,
    session_id: str,
    harness: str | None,
    transcript_path: str | None,
    cwd: Path | None,
    config: Config,
    store: Store,
    state: RecallState,
    posted: Mapping[str, Any] | None,
) -> HookResult | None:
    """The session brief for a session no SessionStart was answered for, or
    None when one was, or when making it failed."""
    key = (harness or DEFAULT_HARNESS, session_id)
    try:
        if state.was_opened(store, key, now=utcnow()):
            return None
        with state.one_start():
            return _recall.session_brief(
                session_id=session_id,
                source="startup",
                harness=harness,
                transcript_path=transcript_path,
                cwd=cwd,
                config=config,
                store=store,
                state=state,
                posted=posted,
            )
    except Exception as exc:  # noqa: BLE001 - the prompt's own answer still counts
        log.warning(
            "the opening this session missed was not shown: %s: %s",
            exc.__class__.__name__,
            exc,
        )
        return None


@hook_body("prompt")
def prompt_hook(
    *,
    prompt: str,
    session_id: str,
    harness: str | None,
    prompt_id: str | None,
    transcript_path: str | None,
    cwd: Path | None,
    config: Config,
    store: Store,
    state: RecallState,
    posted: Mapping[str, Any] | None,
) -> HookResult:
    """`recall.prompt_recall`, led by `missed_opening` when there is one.
    What the brief shows, the recall does not point at again. Where the
    daemon has to ask the client about its location, that question alone is
    the answer; the client posts the prompt again with what it read."""
    opening = missed_opening(
        session_id=session_id,
        harness=harness,
        transcript_path=transcript_path,
        cwd=cwd,
        config=config,
        store=store,
        state=state,
        posted=posted,
    )
    if opening is not None and "ask" in (opening.membership or {}):
        return replace(opening, surface="prompt_recall")
    result = _recall.prompt_recall(
        prompt=prompt,
        session_id=session_id,
        harness=harness,
        prompt_id=prompt_id,
        transcript_path=transcript_path,
        cwd=cwd,
        config=config,
        store=store,
        state=state,
        posted=posted,
    )
    if opening is None or not opening.stdout:
        return result
    # A caller nothing could be read for is told so by both.
    parts = [opening.stdout]
    if result.stdout and result.stdout not in opening.stdout:
        parts.append(result.stdout)
    text = "\n".join(part.rstrip("\n") for part in parts)
    return replace(
        result,
        stdout=text,
        chars=len(text),
        ids=(*opening.ids, *result.ids),
        event_id=result.event_id or opening.event_id,
        membership=result.membership or opening.membership,
    )
