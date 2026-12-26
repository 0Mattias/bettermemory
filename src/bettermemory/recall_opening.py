"""Two openings beside the session's own: the one the prompt hook gives when a
session missed it, with the prompt recall after it, and a subagent's.

A session's rules reach it through one hook, SessionStart. When that hook
gets no answer in its time (a daemon that starts slowly, one busy with
other sessions' openings, a store another process holds), Claude Code goes
on without them, and nothing asks again. The log and the state know: a
SessionStart that was answered leaves its mark (`RecallState.was_opened`).
So the first prompt of a session without one is answered with the session
brief as a startup prints it, and then with its own pointers. A failure
here costs the prompt nothing: the next one tries again.

A subagent starts with its task and none of the conversation, the rules its
session was given among it, and it writes files as the session does. So
Claude Code's SubagentStart hook gives it the rules that apply where it works
(`subagent_rules`), and nothing else of the brief.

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
from .brief_select import _select_brief, brief_layout
from .config import Config
from .events import hook_body
from .location import Exchange
from .membership_records import SESSION_BRIEF, UNRESOLVED_STATES
from .models import generate_ulid, utcnow
from .origin import capture_caller
from .recall import HookResult
from .recall_admission import (
    _delivery_membership,
    _rc3_admitted,
    _resolve_caller,
    admission_for,
    disputed_marks,
)
from .recall_state import DEFAULT_HARNESS, SOURCE_SUBAGENT, RecallState, Subagent
from .store import Store


log = logging.getLogger("bettermemory.recall")

__all__ = ["missed_opening", "prompt_hook", "subagent_rules"]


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
) -> tuple[HookResult, bool] | None:
    """The session brief for a session no SessionStart was answered for,
    with whether it is the prompt's whole answer; None when one was
    answered, or when making the brief failed. It is the whole answer while
    the daemon asks the client about its location, and where nothing could
    be read there: the recall would show nothing either, and would log the
    same folder a second time."""
    key = (harness or DEFAULT_HARNESS, session_id)
    try:
        if state.was_opened(store, key, now=utcnow()):
            return None
        found = _resolve_caller(
            store=store,
            cfg=config,
            cwd=cwd,
            origin=None,
            posted=posted,
            session_id=session_id,
        )
        if isinstance(found, Exchange):
            ask = {"ask": found.to_reply()}
            return HookResult(stdout="", surface="prompt_recall", membership=ask), True
        with state.one_start():
            opening = _recall.session_brief(
                session_id=session_id,
                source="startup",
                harness=harness,
                transcript_path=transcript_path,
                cwd=cwd,
                config=config,
                store=store,
                state=state,
                posted=posted,
                resolution=found,
            )
        unread = found is not None and found.outcome in UNRESOLVED_STATES
        return opening, unread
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
    missed = missed_opening(
        session_id=session_id,
        harness=harness,
        transcript_path=transcript_path,
        cwd=cwd,
        config=config,
        store=store,
        state=state,
        posted=posted,
    )
    opening = missed[0] if missed is not None else None
    if missed is not None and missed[1]:
        return replace(missed[0], surface="prompt_recall")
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


@hook_body("session-start")
def subagent_rules(
    *,
    session_id: str | None,
    agent_id: str | None,
    agent_type: str | None,
    harness: str | None,
    transcript_path: str | None,
    cwd: Path | None,
    config: Config,
    store: Store,
    state: RecallState,
    posted: Mapping[str, Any] | None,
) -> HookResult:
    """The rules that apply where a subagent starts, laid out as the session
    brief lays them out; empty without one, with `session_brief` off, and for
    a caller nothing could be read for.

    The hook runs again when the subagent is resumed, and for every message to
    a teammate, and Claude Code leaves out a text the subagent still has. So
    the rules are given each time as they stand, and the `session_brief` row
    (source ``subagent``) is written when they hold one its log does not have
    yet. The row carries the subagent's id: the session's own segment has seen
    nothing of it, and the counters leave it out, since no Stop says what a
    subagent did with a rule."""
    empty = HookResult.empty("session_brief")
    agent = Subagent.from_payload(agent_id, agent_type)
    if not session_id or agent is None or not config.behavior.session_brief:
        return empty
    found = _resolve_caller(
        store=store,
        cfg=config,
        cwd=cwd,
        origin=None,
        posted=posted,
        session_id=session_id,
    )
    if isinstance(found, Exchange):
        ask = {"ask": found.to_reply()}
        return HookResult(stdout="", surface="session_brief", membership=ask)
    admission = admission_for(SESSION_BRIEF, store, found)
    if admission.nothing is not None:
        return empty
    now = utcnow()
    selection = state.read_together(
        (store.path, found, "", True),
        lambda: _select_brief(
            store, admission=admission, probe="", cfg=config, now=now, rules_only=True
        ),
    )
    disputed = disputed_marks(store.open_conflict_pairs())
    layout = brief_layout(selection, disputed=disputed)
    text = layout.text()
    if not text:
        return empty
    ids = layout.ids()
    key = (harness or DEFAULT_HARNESS, session_id)
    scope = RecallState(agent_id=agent.agent_id).segment(store, key, now=now)
    event_id = None
    if not scope.shown.issuperset(ids):
        caller = capture_caller(cwd)
        shown = [memory for memory in selection.standing if memory.id in set(ids)]
        event_id = _recall._record_brief(
            ids,
            chars=len(text),
            extra={
                "standing": ids,
                "work": [],
                "values": [],
                "left_out": layout.left_out,
                "omitted": [],
                "rc3_admitted": _rc3_admitted(shown, caller, project_only=True),
            },
            event_id=generate_ulid(),
            store=store,
            cfg=config,
            key=key,
            caller=caller,
            opened_by=SOURCE_SUBAGENT,
            view_segment=scope.segment,
            membership=_delivery_membership(found, admission),
            compaction=agent.fields(),
            transcript_path=transcript_path,
        )
    return HookResult(
        stdout=text,
        surface="session_brief",
        ids=tuple(ids),
        chars=len(text),
        event_id=event_id,
    )
