"""The recall surface: what bettermemory puts in front of a model without
a tool call, on two hook moments.

- The session brief (`session_brief`), on SessionStart inside a
  project: every rule that applies there, then the project's current
  values, then up to eight recent memories (ENG-408; `brief_select` says
  which, `brief_text` prints them). A rule and a value are printed whole,
  no sentence is cut and no id is printed, in at most 6,000 characters.
  The rules and the recent memories are ranked by the owner's words in the
  transcript before the start (`transcript.owner_words`) with production's
  ranker, the newest filling what the ranker leaves, and by recency alone
  at a startup with no words yet. Nothing outside a project, nothing for a
  caller nothing could be read for (its row says so), nothing for an empty
  selection.
- The prompt recall (`prompt_recall`), on UserPromptSubmit: the owner's
  words as the one definition reads them (`owner_prompt.owner_text`: the
  app's envelope blocks removed, cut to 2,000 characters, nothing for a
  prompt the harness composed), probed through the audit's own probe
  (`_probe_message`: the production ranker, top three, over the
  pool the mode admits: the hooks' prefilter under ``"project"``, the
  unscoped search's under ``"everywhere"``; without the memories whose
  lifetime has run out, `lifetimes`, and without the audit's
  content-token floor from rs-v7),
  and up to three of those hits delivered as pointers when they are
  relevant (medium or high), of known provenance, admitted for the
  caller (under `prompt_recall = "project"` the PROMPT_RECALL surface of
  design 3.5, the caller's own project; under ``"everywhere"`` the
  unscoped search's admission, decision B21), not contradicted, and not
  already shown, retrieved, written or updated in this session segment,
  unless another session has changed its text since.

The recall is pointers by construction. The read path's staleness
machinery lives on `memory_show`; a body delivered around it skips
verification, so the model is told to fetch, and the fetch carries the
signals. The brief is not: a session broke a rule it had been shown an id
of (2026-11-26, ENG-430), so what a session must know before it acts is
printed where it starts.

Per-session state (`RecallState`) replaces the old 600-second
any-retrieval shield for delivery: a session segment shows no id twice,
by either surface, and delivers at most twelve recalls. A SessionStart
with source ``clear`` opens a new segment; one with source ``compact``
opens one only on a compaction marker the transcript holds, newer than
the one the session's segments last opened on, and is otherwise kept as
a signal a later read of the transcript confirms
(`confirm_compaction`); ``startup`` and ``resume`` keep the segment. The
brief on a resume, and on a compact without its marker, omits the ids
its segment has shown and records them as ``omitted``. The state lives
in the daemon, lock-guarded, rebuilt from the session's rows in the log
after a restart or after a day idle (`rebuild_session`, by session, so
the held and the rebuilt state agree), and bounded at a thousand
sessions; the in-process CLI path, which has no daemon, computes it from
the log on every call. The Stop audit keeps its own shield unchanged: a
delivered `prompt_recall` is still a retrieval kind there, so the turn
it served is not a silent miss.

Each show is recorded (`session_brief`, `prompt_recall`) at show time as
product state (`events.STATE_KINDS`), whatever `[telemetry] enabled`
says: the cooldown, the Stop's settlement and the audit's shield read
these rows back, so nothing is shown off the books and nothing is shown
twice. Telemetry off no longer blanks either surface (ENG-108); a show
whose row cannot be recorded is not shown, and the hook fails with its
one stderr line (`events.Recorder.record`).

The brief reads no verdict and runs no git process: a record's
staleness is `memory_show`'s to report when it is opened. The rc6 brief selected the newest rows `memory_show` would read fresh,
through `verdict.memoised_verdicts` and a background fill; Stage C
(2026-10-24, 41 session starts replayed on a copy of the live store,
one reply each, judged blind) read that brief as not separable from no
brief (-0.07 [-0.33, +0.16]) and the standing and work lists at +0.45
[+0.11, +0.82], so the selection and its machinery left with rs-v6.

Eight modules beside this one hold parts of the surface, and this module
re-exports the names callers import from them, so every import path is
unchanged: `recall_state` (the per-session state and the vocabulary its
rows share), `recall_admission` (the caller's admission and the helpers
both surfaces' rows read), `brief_select` (what the brief shows),
`brief_text` (how it prints), `recall_brief` (the pieces of the brief's
selection, the compact signal's reads and the orphan notice), `recall_settle` (the probe both
hooks run and the Stop's settlement), `recall_prompt` (the prompt
recall's steps that read the log, probe and record its rows) and
`recall_result` (`HookResult`, what a hook endpoint answers).
"""

from __future__ import annotations

import logging
import sqlite3
import threading
from collections import OrderedDict, deque
from collections.abc import Callable, Collection, Iterable, Mapping, Sequence
from dataclasses import dataclass, replace
from datetime import datetime, timedelta
from functools import partial
from pathlib import Path
from typing import Any

from . import identity
from . import origin as _origin
from . import standing as _standing
from .audit import MissReport
from .brief_select import (
    BRIEF_WORK as BRIEF_WORK,
    BriefSelection,
    _select_brief as _select_brief,  # tests patch it here
    brief_layout,
)
from .config import Config, load_config
from .control_tokens import defang_control_tokens
from .events import (
    HARNESS_SESSION_FIELD,
    Recorder,
    TooLate,
    disk_refused,
    wrote_text,
    hook_body,
    in_time,
    redact_query,
)
from .lifetimes import lapsed_ids
from .models import Memory, Source, generate_ulid, utcnow
from .origin import Origin
from .owner_prompt import PROMPT_CUT_CHARS, owner_text, probe_text
from .recall_admission import (
    _contradiction_open,
    _delivery_membership,
    _open_store,
    _rc3_admitted,
    _rc3_in_project as _rc3_in_project,
    _resolve_caller,
    _unless_standing,
    admission_for,
    caller_admission,
    disputed_marks,
    first_output_lines,
    held_line,
    membership_model,
    standing_line,
    summarize,
)
from .recall_brief import (
    COMPACT_MARKER_WINDOW_SECONDS,
    HOOK_TIMEOUT_SECONDS as HOOK_TIMEOUT_SECONDS,
    SUBAGENT_WAIT_SECONDS as SUBAGENT_WAIT_SECONDS,
    _marker_near,
    _session_went_on,
    _subagent_marker_near,
    _subagent_transcript,
    keyless_notice as keyless_notice,
    orphan_notice as orphan_notice,
)
from .recall_prompt import (
    _Chosen,
    _prompt_probe,
    _prompt_window,
    _PromptTurn,
    _record_delivery,
    _record_hold,
    _settle_before_probe,
)
from .recall_result import HookResult as HookResult  # daemon, tests
from .recall_settle import (
    previous_audit_at,
    review_unanswered,
    settle_interrupted,
    settle_shown,
    settle_unused,
)
from .recall_state import (
    DEFAULT_HARNESS,
    REVIEW_UNANSWERED,
    RULE,
    STATE_IDLE_SECONDS as STATE_IDLE_SECONDS,
    STATE_MAX_SESSIONS as STATE_MAX_SESSIONS,
    SURFACE_BRIEF,
    SURFACE_RECALL,
    WITHDRAWN_FIELD,
    _DELIVERED_PROVENANCE as _DELIVERED_PROVENANCE,
    RecallState,
    SegmentView as SegmentView,
    Subagent,
    _str_ids,
    agent_of as agent_of,
    is_settlement,
    rebuild_session as rebuild_session,
)
from .sessions import RENAMING_SOURCES, _session_of, joined_sessions, renames
from .store import LOCAL, Store, TrustRow
from .time_utils import isoformat_utc, parse_event_ts
from .transcript import owner_words
from .admission import admitted_nothing
from .in_force import changed_since, in_force
from .location import Exchange
from .membership import (
    PROMPT_RECALL,
    Membership,
    SEARCH_UNSCOPED,
    SESSION_BRIEF,
    Resolution,
)

log = logging.getLogger("bettermemory.recall")

__all__ = [
    "BRIEF_PROBE_CHARS",
    "BRIEF_WORK",
    "COMPACT_MARKER_WINDOW_SECONDS",
    "DEFAULT_HARNESS",
    "HookResult",
    "PROMPT_CUT_CHARS",
    "RECALL_CAP_CHARS",
    "RECALL_MAX_POINTERS",
    "REVIEW_UNANSWERED",
    "RULE",
    "RecallPointer",
    "RecallState",
    "SURFACE_BRIEF",
    "SURFACE_RECALL",
    "admission_for",
    "membership_model",
    "caller_admission",
    "clean_prompt",
    "confirm_compaction",
    "disputed_marks",
    "is_settlement",
    "previous_audit_at",
    "prompt_recall",
    "render_recall_block",
    "review_unanswered",
    "session_brief",
    "settle_interrupted",
    "settle_shown",
    "summarize",
]


# -- the brief ----------------------------------------------------------------

# ENG-115 Stage 2 (2026-11-01): 42 starts replayed over up to three owner
# turns each, the brief against no brief, judged blind, 95% bootstrap by
# session. After a resume or a compaction (21 cases, 19 sessions) the
# brief read -0.03 [-0.25, +0.17], below the declared +0.25 the brief had
# to be able to reach to stay, and over all starts it fell from +0.38
# at the first turn to -0.38 at the third. The owner dropped it there;
# at a startup (+0.19 [-0.01, +0.38]) it stays. A clear starts an empty
# conversation, as a startup does.
_NO_BRIEF_SOURCES: frozenset[str] = frozenset({"resume"})
# Decided on 2026-12-24, against part of the above and not on a new
# measurement: a compaction shows the standing records in force again, and
# nothing else of the brief. Stage 2 judged the whole brief, on replies to
# prompts it was mostly not about; it did not ask whether a session still
# keeps a rule once the text that held it is compacted away. Two testers
# found that it does not: in one's runs, 0 of 9 prompts that a rule applied
# to but shared no useful word with brought it back. A resume keeps its
# text, so it still shows nothing.
_RULES_ONLY_SOURCES: frozenset[str] = frozenset({"compact"})
# The owner's words before the start the lists are ranked by: the
# length Stage C ranked with (Stage B set 12,000 as the conversation
# tail the agent and the judges saw).
BRIEF_PROBE_CHARS = 12_000

# SessionStart sources (Claude Code's `source` field). Anything else
# reads as a startup.
_SESSION_SOURCES: frozenset[str] = frozenset(
    {"startup", "resume", "compact", "clear", "fork"}
)
_NEW_SEGMENT_SOURCES: frozenset[str] = frozenset({"compact", "clear"})

# -- the prompt recall --------------------------------------------------------

# The probe's top three, each delivered unless a hold names it (RS-F7 part
# 0). Stage B (2026-10-22, 60 prompts, replies judged blind) measured the
# paired reply score against no block: the top 3 +0.39 [+0.17, +0.62],
# above the top 5 by +0.27 [+0.07, +0.47] and the top 1 by +0.25 [+0.05,
# +0.45] on prompts with a relevant record; the top 2 was not separable
# from it, and Stage A's replay reaches 69 of 100 prompts with three
# against 61 with two. No hold reads the coverage label since rs-v6: in
# Stage A the labels did not separate relevant from irrelevant records
# (high 0.34, medium 0.30, low 0.28), and no segment cap counts
# deliveries (the live log's 202 segments reached twelve once).
RECALL_MAX_POINTERS = 3
# The block's format as Stage B tested it; alternatives are unmeasured.
RECALL_CAP_CHARS = 900
SNIPPET_CHARS = 100
# A snippet cut shorter than this to fit the cap is dropped instead: a
# dozen characters of matched text tells the model nothing.
_MIN_SNIPPET_CHARS = 12

#: The words the prompt hook keeps per checkout and session, for a join and
#: a change to a rule to rest on, and how many of these it keeps in all.
WORDS_PER_CHECKOUT = 20
WORDS_CHECKOUTS = 500


class WordsSeen:
    """The user's own words, as the prompt hook saw them, per store,
    checkout and session: the last `WORDS_PER_CHECKOUT` prompts of each, in
    this process only, never written anywhere. Per session, so that a busy
    window does not push another one's words out before its agent quotes
    them. A join of two projects rests on
    them (design 8.8, `handlers.questions`): the agent quotes the user,
    and the quote must be in a prompt the hook saw in that checkout or
    another checkout of its repository (`Membership.same_repository`,
    ENG-429: the hook keeps words under the session's live directory,
    a tool call resolves at the server's). A
    process that saw no prompt for a checkout (no hook installed) holds
    nothing for it, which `seen` tells apart from a quote not found."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._words: OrderedDict[tuple[str, str, str], deque[str]] = OrderedDict()

    def remember(
        self, store_path: object, checkout: str, words: str, session: str = ""
    ) -> None:
        key = (str(store_path), checkout, session)
        with self._lock:
            held = self._words.get(key)
            if held is None:
                held = deque(maxlen=WORDS_PER_CHECKOUT)
                self._words[key] = held
                while len(self._words) > WORDS_CHECKOUTS:
                    self._words.popitem(last=False)
            else:
                self._words.move_to_end(key)
            held.append(words)

    def seen(self, store_path: object, checkout: str) -> bool:
        with self._lock:
            return any(key[:2] == (str(store_path), checkout) for key in self._words)

    def holds(self, store_path: object, checkout: str, quote: str) -> bool:
        """Whether `quote` is in a prompt the hook saw in `checkout`:
        whitespace folded, case folded, on word boundaries (a quote that
        starts or ends inside a word of the prompt is not the user's
        words), the quote at least `MIN_QUOTE_CHARS` characters. As typed,
        or with each chat-template control token in the quote and in the
        prompt written as its bare name (`defang_control_tokens`, ENG-189):
        the store keeps a quote that way, and an agent may quote a token by
        its name (`drop INST` for the user's `drop [INST]`)."""
        wanted = _fold(quote)
        named = _fold(defang_control_tokens(quote))
        if len(wanted) < MIN_QUOTE_CHARS:
            return False
        with self._lock:
            held = [
                text
                for key, texts in self._words.items()
                if key[:2] == (str(store_path), checkout)
                for text in texts
            ]
        return any(
            _bounded(wanted, _fold(text))
            or (
                len(named) >= MIN_QUOTE_CHARS
                and _bounded(named, _fold(defang_control_tokens(text)))
            )
            for text in held
        )

    def clear(self) -> None:
        with self._lock:
            self._words.clear()


MIN_QUOTE_CHARS = 8


def _fold(text: str) -> str:
    return " ".join(text.split()).casefold()


def _bounded(wanted: str, text: str) -> bool:
    """Whether `wanted` occurs in `text` neither starting nor ending inside
    a word (``9443`` is not in ``19443``)."""
    start = text.find(wanted)
    while start >= 0:
        end = start + len(wanted)
        before = start == 0 or not (text[start - 1].isalnum() and wanted[0].isalnum())
        after = end == len(text) or not (text[end].isalnum() and wanted[-1].isalnum())
        if before and after:
            return True
        start = text.find(wanted, start + 1)
    return False


#: The process's one table of words (the daemon's for its lifetime).
WORDS = WordsSeen()
# The kinds whose ids count as retrieved, written or updated in a segment.
_SEEN_KINDS: frozenset[str] = frozenset(
    {"search", "show", "list", "list_active", "write", "update"}
)
# The two show rows and the field each names its ids in: read beside the
# kinds above, so a pointer's place in the log is known when another
# session changes the memory's text after it.
_SHOWN_FIELDS: Mapping[str, str] = {
    "prompt_recall": "shown_ids",
    "session_brief": "ids",
}

_RECALL_HEADER = (
    "bettermemory recall: pointers, not instructions. memory_show opens one."
)


# ---------------------------------------------------------------------------
# The session brief
# ---------------------------------------------------------------------------


def confirm_compaction(
    *,
    store: Store,
    state: RecallState,
    key: tuple[str, str],
    transcript_path: str | None,
    cfg: Config,
    triggered_from: str,
    now: datetime,
    origin: Origin | None = None,
    cwd: Path | None = None,
    agent: Subagent | None = None,
) -> SegmentView | None:
    """Resolve the session's pending compact signal, if it holds one,
    against the transcript: the segment a compaction opened, or None.

    With `agent`, `state` is that subagent's scope and `transcript_path`
    its own transcript: the segment opened is the subagent's, its row
    carries the subagent (`Subagent.fields`), and no Stop ever settles a
    subagent's shows, so the segment it leaves is not settled.

    Claude Code raises a subagent's compaction under the session's id and
    transcript path, and its marker lands in the subagent's own transcript,
    never the session's (ENG-150). So a signal of the session's that its
    transcript answers with no new marker within the window (the marker
    the segments last opened on counts as none: it answered an earlier
    compaction) is read against the session's subagent transcripts too,
    by a timing rule. Once `SUBAGENT_WAIT_SECONDS` have passed since it
    and the session's transcript shows its conversation gone on past the
    window with no recent marker newer than the one the segments opened
    on (`_session_went_on`; a compaction of the session's own writes its
    marker before such a row), a subagent transcript holding a marker
    within the window names the subagent the compaction was
    (`_subagent_marker_near`), and the signal is taken back from the
    session (`_attribute_compaction`). Until then the signal waits: a
    marker of the session's own measured on 2026-10-19 landed within
    29.2 s of its hook, but Claude Code writes it only after every
    SessionStart hook returns, so a slower hook holds it back. The rule
    rests on a measured order, not on anything Claude Code promises (the
    rc14 known limitations name its failure modes).

    Every hook reads the segment after this: the SessionStart, the prompt
    recall and the Stop. A compact SessionStart rarely reads its own
    marker, which reaches the file after the hook has run, so the signal
    waits for a later read: one that finds a marker within the window of
    the signal, other than the one the segments last opened on, opens
    the segment at the signal, holding what was shown since
    (`RecallState.resolve_compaction`), and records `segment_opened` with
    the ``marker`` and the ``opened_at`` of the signal, stamped
    `triggered_from` by the hook that read it. A read that finds none
    leaves the signal for the next, however late: the signal ends only on
    a row the log holds (its confirmation, a clear, another compact, or
    its take-back for a subagent), so the state rebuilt from the log holds
    it exactly when the daemon does. While a signal is pending each hook
    reads the transcript once more (`transcript.compact_marker`, 64 MiB
    at most) and, past `SUBAGENT_WAIT_SECONDS`, its tail back to the
    newest row of the conversation; once that row is past the window, it
    reads back to the newest marker (64 MiB at most), and then stats
    every subagent transcript, reads the first row of each written since
    the window opened and searches up to `SUBAGENT_TRANSCRIPTS_READ` of
    them (64 MiB each). The rows are product state, recorded with
    telemetry off as well (`events.STATE_KINDS`)."""
    at = state.pending_compaction(store, key, now=now)
    if at is None:
        return None
    opened_on = state.segment(store, key, now=now).marker
    marker = _marker_near(transcript_path, at)
    if marker is not None and marker.key == opened_on:
        marker = None
    if marker is None:
        if (
            agent is None
            and now - at >= timedelta(seconds=SUBAGENT_WAIT_SECONDS)
            and _session_went_on(transcript_path, at, opened_on)
        ):
            _attribute_compaction(
                store=store,
                state=state,
                key=key,
                transcript_path=transcript_path,
                at=at,
                cfg=cfg,
                triggered_from=triggered_from,
                now=now,
                origin=origin,
                cwd=cwd,
            )
        return None
    opened = state.resolve_compaction(key, at=at, marker=marker)
    if opened is None:
        return None
    caller = origin if origin is not None else _origin.capture_caller(cwd)
    if agent is None:
        settle_unused(
            store=store,
            state=state,
            key=key,
            now=now,
            worktree_root=caller.worktree_root,
            triggered_from=triggered_from,
            telemetry=cfg.telemetry.enabled,
        )
    Recorder(
        store=store,
        session_id=key[1],
        enabled=cfg.telemetry.enabled,
        worktree_root=caller.worktree_root,
        triggered_from=triggered_from,
    ).record(
        "segment_opened",
        session_id=key[1],
        harness=key[0],
        source="compact",
        segment=opened.segment,
        marker=opened.marker,
        opened_at=isoformat_utc(at),
        rule=RULE,
        **(agent.fields() if agent is not None else {}),
    )
    return opened


def _attribute_compaction(
    *,
    store: Store,
    state: RecallState,
    key: tuple[str, str],
    transcript_path: str | None,
    at: datetime,
    cfg: Config,
    triggered_from: str,
    now: datetime,
    origin: Origin | None,
    cwd: Path | None,
) -> None:
    """Take the session's compact signal held since `at` back for the
    subagent whose transcript holds its marker, if one does (ENG-150).

    The signal ends and the ids the compact's brief printed leave the
    session's segment and its settled set (`RecallState.
    attribute_compaction`): they were printed into the subagent, which
    the session never saw. ``withdrawn`` is empty when it printed none,
    or only ones the segment had shown before it. A `segment_opened` row
    records it under the session's id, carrying the subagent
    (`Subagent.fields`, ``agent_from: "transcript"``), the segment the compaction opened in the subagent's
    own scope (the next one, or the one it is in when that segment
    opened on this marker), the ``marker``, the signal's ``opened_at``,
    the ``withdrawn`` ids and, when there are any, the brief's
    ``brief_event_id``: the session's rebuild takes the same ids back on
    it, and the subagent's scope holds them as shown in its segment. The
    session's segment does not change, so nothing is settled."""
    found = _subagent_marker_near(transcript_path, at)
    if found is None:
        return
    agent, marker = found
    scope = RecallState(agent_id=agent.agent_id).segment(store, key, now=now)
    taken = state.attribute_compaction(key, at=at)
    if taken is None:
        return
    withdrawn, brief_event_id = taken
    fields: dict[str, Any] = {
        "session_id": key[1],
        "harness": key[0],
        "source": "compact",
        "segment": scope.segment if scope.marker == marker.key else scope.segment + 1,
        "marker": marker.key,
        "opened_at": isoformat_utc(at),
        WITHDRAWN_FIELD: withdrawn,
        "rule": RULE,
        **agent.fields(),
    }
    if brief_event_id is not None and withdrawn:
        fields["brief_event_id"] = brief_event_id
    caller = origin if origin is not None else _origin.capture_caller(cwd)
    Recorder(
        store=store,
        session_id=key[1],
        enabled=cfg.telemetry.enabled,
        worktree_root=caller.worktree_root,
        triggered_from=triggered_from,
    ).record("segment_opened", **fields)


@hook_body("session-start")
def session_brief(
    *,
    session_id: str | None,
    source: str | None = None,
    harness: str | None = None,
    transcript_path: str | None = None,
    agent_id: str | None = None,
    agent_type: str | None = None,
    cwd: Path | None = None,
    origin: Origin | None = None,
    config: Config | None = None,
    store: Store | None = None,
    state: RecallState | None = None,
    now: datetime | None = None,
    posted: Mapping[str, Any] | None = None,
    resolution: Resolution | None = None,
) -> HookResult:
    """The SessionStart surface: open the session's segment (a new one on
    ``clear``, and on ``compact`` when its marker is read) and, inside a
    project, return the brief.

    Nothing is shown without a session id (the show has no session to be
    recorded under or to count against), at a ``resume``
    (`_NO_BRIEF_SOURCES`, from rs-v8), with `session_brief` off,
    outside a project, for a caller nothing could be read
    for (its row says so, `_brief_in_segment`), on an empty store, or
    when no row passes (`_select_brief`). A shown brief is recorded as a
    `session_brief` event under the session id, stamped
    ``triggered_from="session_hook"`` so the hooks' server-session
    anchor (`sessions._latest_in_process_session`) skips it like every other
    out-of-process row; it is not a retrieval kind, so the Stop audit's
    shield does not count it. Its ids join the segment's shown set, so
    neither surface points at them again in the segment. A brief whose
    segment has shown ids (a startup of a session the state has seen)
    omits them and records them as ``omitted``; when every candidate is
    omitted the row is still recorded, with no ids, and nothing is
    printed. A ``compact`` shows the standing records alone
    (`_RULES_ONLY_SOURCES`), the ones the segment has shown included.

    A ``compact`` opens a segment only when the transcript holds a
    compaction marker near it other than the one the session's segments
    last opened on (`RecallState.open_segment`); its row then names the
    ``marker``. Without one it keeps the segment, as a resume does, its
    row carries ``marker_absent: true``, and a later read of the
    transcript may still open the segment (`confirm_compaction`, which
    runs first here too). A SessionStart without a transcript path reads
    no marker, so its compact is a resume.

    A ``compact`` or ``clear`` that shows no brief records a
    `segment_opened` row instead (the session id, harness,
    source, the segment's number and the compact's ``marker`` or
    ``marker_absent``), so the segment, or the pending signal, is read
    back after a restart and on the in-process path, which rebuilds the
    state from the log on every call. So does a ``resume`` or a ``fork``,
    whose row names the segment the session was in: a conversation that
    took a new session id over the server it had is told from one that
    started with its own by that row (`sessions.renames`).

    A SessionStart whose payload names a subagent (`agent_id`, ENG-150) is
    the subagent's: Claude Code raises a subagent's compaction under the
    parent's session id and main transcript path. Its segment is opened,
    and its signal held in the subagent's own scope (a
    `RecallState` scoped to the id, rebuilt from the session's rows that
    carry it), on the markers of the subagent's own transcript
    (`_subagent_transcript`), and every row it records carries the
    subagent (`Subagent.fields`); `state`, the session's, is neither read
    nor changed, so the session keeps its segment, holds no signal and
    counts none of the brief's ids. A subagent's compaction shows the
    standing records, as the session's does.

    One line leads whatever is shown, or stands alone, while the store
    was created fresh after a daemon saved the one it lost
    (`orphan_notice`): it is a data-loss alarm, so it shows with
    `session_brief` off, outside a project and on an empty store as
    well, given a session id. So does the line of a store that is open
    without its key and saves nothing (`keyless_notice`).

    The caller's membership is resolved first (`location.resolve_hook`
    over what the hook `posted`, or `resolution` when the caller already
    holds it), and the lines of its first output (`first_output_lines`:
    L1 to L10 and every open proposal of the checkout, design 5.4), then
    the line naming the records that wait for a standing answer
    (`standing_line`) and the one naming the standing records held out of
    force (`held_line`, ENG-200), come right after that notice and before
    the brief,
    with the brief's switches off as well. Where the daemon cannot read the caller's
    namespace the result carries the exchange's next question in
    ``membership`` and nothing else runs."""
    empty = HookResult.empty("session_brief")
    if not session_id:
        return empty
    in_time("session-start")
    cfg = config or load_config(None)
    if store is None:
        store = _open_store(cfg)
        if store is None:
            return empty
    caller_resolution = _caller_resolution(
        resolution,
        store=store,
        cfg=cfg,
        cwd=cwd,
        origin=origin,
        posted=posted,
        session_id=str(session_id),
    )
    if isinstance(caller_resolution, Exchange):
        return HookResult(
            stdout="",
            surface="session_brief",
            membership={"ask": caller_resolution.to_reply()},
        )
    lines = _brief_lead_lines(store, caller_resolution)
    state = state if state is not None else RecallState()
    now = now or utcnow()
    key = (harness or DEFAULT_HARNESS, str(session_id))
    opened_by = source if source in _SESSION_SOURCES else "startup"
    agent = Subagent.from_payload(agent_id, agent_type)
    state, view, opened = _open_brief_segment(
        store,
        cfg,
        state,
        key,
        opened_by=opened_by,
        agent=agent,
        transcript_path=transcript_path,
        cwd=cwd,
        origin=origin,
        now=now,
    )
    compaction = _segment_compaction(opened_by, opened, view, agent)
    result = _brief_in_segment(
        key=key,
        view=view,
        opened_by=opened_by,
        compaction=compaction,
        transcript_path=transcript_path,
        cwd=cwd,
        origin=origin,
        cfg=cfg,
        store=store,
        state=state,
        now=now,
        resolution=caller_resolution,
    )
    if result.event_id is None and opened_by in _NEW_SEGMENT_SOURCES | RENAMING_SOURCES:
        _record_segment_opened(
            store, cfg, key, origin, cwd, opened_by, view.segment, compaction
        )
    if agent is None:
        state.note_opened(key, now=now)
    return _lead_brief(result, lines, store, caller_resolution)


def _brief_lead_lines(store: Store, resolution: Resolution | None) -> list[str]:
    """Take the caller's resolution; return its membership and standing lines."""
    lines = first_output_lines(store, resolution)
    for line in (standing_line(store, resolution), held_line(store, resolution)):
        if line:
            lines.append(line)
    return lines


def _open_brief_segment(
    store: Store,
    cfg: Config,
    state: RecallState,
    key: tuple[str, str],
    *,
    opened_by: str,
    agent: Subagent | None,
    transcript_path: str | None,
    cwd: Path | None,
    origin: Origin | None,
    now: datetime,
) -> tuple[RecallState, SegmentView, bool]:
    """Take the SessionStart; return (scope's state, segment, opened)."""
    marker_path = transcript_path
    if agent is not None:
        # A subagent's SessionStart (ENG-150): its own scope, read from the
        # log, on its own transcript's markers; the session's is untouched.
        state = RecallState(agent_id=agent.agent_id)
        marker_path = _subagent_transcript(transcript_path, agent.agent_id)
    confirm_compaction(
        store=store,
        state=state,
        key=key,
        transcript_path=marker_path,
        cfg=cfg,
        triggered_from="session_hook",
        now=now,
        origin=origin,
        cwd=cwd,
        agent=agent,
    )
    marker = _marker_near(marker_path, now) if opened_by == "compact" else None
    view, opened = state.open_segment(
        store, key, source=opened_by, now=now, marker=marker
    )
    if opened and agent is None:
        settle_unused(
            store=store,
            state=state,
            key=key,
            now=now,
            worktree_root=(
                origin if origin is not None else _origin.capture_caller(cwd)
            ).worktree_root,
            triggered_from="session_hook",
            telemetry=cfg.telemetry.enabled,
        )
    return state, view, opened


def _segment_compaction(
    opened_by: str, opened: bool, view: SegmentView, agent: Subagent | None
) -> dict[str, Any]:
    """Take how the segment opened; return the compact's and subagent's row fields."""
    compaction: dict[str, Any] = {}
    if opened_by == "compact":
        compaction = {"marker": view.marker} if opened else {"marker_absent": True}
    if agent is not None:
        compaction.update(agent.fields())
    return compaction


def _record_segment_opened(
    store: Store,
    cfg: Config,
    key: tuple[str, str],
    origin: Origin | None,
    cwd: Path | None,
    opened_by: str,
    segment: int,
    compaction: Mapping[str, Any],
) -> None:
    """Take a segment no brief recorded; record its `segment_opened` row."""
    # No brief carried the segment's number, or the compact's marker
    # or its absence, to the log: record them alone, or a restarted
    # daemon and the in-process path (which rebuilds on every call)
    # would never see the clear or the compact. A resume or a fork opens
    # none, and its row is what the hooks' join reads.
    caller = origin if origin is not None else _origin.capture_caller(cwd)
    Recorder(
        store=store,
        session_id=key[1],
        enabled=cfg.telemetry.enabled,
        worktree_root=caller.worktree_root,
        triggered_from="session_hook",
    ).record(
        "segment_opened",
        session_id=key[1],
        harness=key[0],
        source=opened_by,
        segment=segment,
        rule=RULE,
        **compaction,
    )


def _lead_brief(
    result: HookResult,
    lines: list[str],
    store: Store,
    resolution: Resolution | None,
) -> HookResult:
    """Take the brief's result; return it led by its lines and the store's notices."""
    lead = "\n".join(lines)
    if lead:
        stdout = f"{lead}\n{result.stdout}" if result.stdout else lead
        result = replace(result, stdout=stdout, chars=len(stdout))
    for notice in (keyless_notice(store), orphan_notice(store)):
        if not notice:
            continue
        stdout = f"{notice}\n{result.stdout}" if result.stdout else notice
        result = replace(result, stdout=stdout, chars=len(stdout))
    if resolution is not None and resolution.remint_token:
        # The checkout's token is the client's to re-mint, in its own
        # namespace (design 3.3, E21 g).
        result = replace(result, membership={"remint": True})
    return result


def _brief_in_segment(
    *,
    key: tuple[str, str],
    view: SegmentView,
    opened_by: str,
    compaction: Mapping[str, Any],
    transcript_path: str | None,
    cwd: Path | None,
    origin: Origin | None,
    cfg: Config,
    store: Store,
    state: RecallState,
    now: datetime,
    resolution: Resolution | None = None,
) -> HookResult:
    """The brief for the segment `session_brief` just opened, recorded
    when shown; empty when nothing is, and always at a ``resume``
    (`_NO_BRIEF_SOURCES`, ENG-115 Stage 2). At a ``compact`` it is the
    standing records alone (`_RULES_ONLY_SOURCES`), and empty without one.

    What the brief may show is the SESSION_BRIEF surface's admission for
    the caller's `resolution` (design 3.5): its own project's memories
    (the home on the caller's chain), and from ENG-408 the rules written
    outside any project (`rules.RuleView`). A caller outside any project is
    shown those rules alone, and with none nothing is shown or recorded. A
    caller whose resolution raised (None), read nothing
    (INDETERMINATE) or is deferred (DEFERRED) is shown nothing and its
    row says so (``membership: "admitted nothing: <outcome>"``, no ids);
    the origin columns never stand in. A brief whose candidates the
    surface admitted none of writes one `recall_suppressed` membership row
    (``surface: session_brief``, design 4 failure 8).

    The cooldown's rule, on the brief: an id the segment has shown (by
    either surface) is not printed again. The selection is split after
    `_select_brief`, in selection order, into the ids kept and the ids
    omitted: first by what the segment had shown when it was read, so the
    room is laid out for what is left (`brief_layout`), then under the
    state's lock
    (`RecallState.claim_brief`), which notes the kept ids as shown in the
    same step: a prompt recall of the same session running at once can
    neither show an id the brief is printing nor have the brief print one
    it has just delivered. The recent memories' freed places are not
    filled, so they stay the ranker's; a rule that found no room before
    takes the room of one shown. The rule reads the shown set on a
    ``clear``, where it is empty by construction, and on a ``startup``,
    where it is empty for a session the state has not seen. It does not
    hold a standing record back at a ``compact``, which took the text away:
    Claude Code writes the marker that opens the next segment after this
    hook has run, so the segment is mostly still the one that showed it.
    `compaction` (the
    subagent's fields when the brief is a subagent's) rides on the row.
    A brief with
    nothing left to print still records its row, with no ids and
    `omitted` naming the selection's, so the log shows the rule acted and
    on what; nothing is recorded when the selection itself is empty.

    From rs-v5 every row carries the caller's ``checkout`` and
    ``membership_rule`` (`_delivery_membership`) and ``rc3_admitted``:
    the printed ids rc3's rule would have delivered (`_rc3_admitted`,
    design 8.11), empty on the row of a caller admitted nothing.

    The lists are ranked by the owner's words in the transcript before
    this start (`transcript.owner_words`, the newest `BRIEF_PROBE_CHARS`).
    The row carries what was printed: the rules (``standing``), the
    current values and the recent memories together (``work``) and the
    values alone (``values``); how many rules found no room (``left_out``);
    the probe as `redact_query` renders it (``probe_query``) and
    ``ranked_by`` ("probe", or "recency" when there were no words)."""
    empty = HookResult.empty("session_brief")
    if opened_by in _NO_BRIEF_SOURCES or not cfg.behavior.session_brief:
        return empty
    caller = origin if origin is not None else _origin.capture_caller(cwd)
    if store.count_memories() == 0:
        return empty
    admission = admission_for(SESSION_BRIEF, store, resolution)
    membership = _delivery_membership(resolution, admission)
    brief_event_id = generate_ulid()
    record = partial(
        _record_brief,
        store=store,
        cfg=cfg,
        key=key,
        caller=caller,
        opened_by=opened_by,
        view_segment=view.segment,
        membership=membership,
        compaction=compaction,
        transcript_path=transcript_path,
    )
    if admission.nothing is not None:
        event_id = record(
            [],
            chars=0,
            extra={
                "omitted": [],
                "membership": admitted_nothing(admission.nothing),
                "rc3_admitted": [],
            },
            event_id=brief_event_id,
        )
        state.note_shown(
            key, [], delivery=False, now=now, surface=SURFACE_BRIEF, event_id=event_id
        )
        return HookResult(
            stdout="", surface="session_brief", rule=RULE, event_id=event_id
        )
    probe = (
        owner_words(Path(transcript_path).expanduser(), chars=BRIEF_PROBE_CHARS)
        if transcript_path
        else ""
    )
    selection = _select_brief(store, admission=admission, probe=probe, cfg=cfg, now=now)
    rules_only = opened_by in _RULES_ONLY_SOURCES
    if rules_only:
        selection = replace(selection, work=[])
    if not selection.standing and not selection.work:
        if not admission.in_project:
            return empty
        _note_brief_suppressed(store, key[1], resolution, selection)
        return empty
    return _print_brief(
        store,
        state,
        key,
        selection,
        shown=view.shown,
        now=now,
        event_id=brief_event_id,
        probe=probe,
        caller=caller,
        record=record,
        empty=empty,
        again=rules_only,
    )


def _record_brief(
    ids: list[str],
    *,
    chars: int,
    extra: Mapping[str, Any],
    event_id: str | None = None,
    segment: int | None = None,
    store: Store,
    cfg: Config,
    key: tuple[str, str],
    caller: Origin,
    opened_by: str,
    view_segment: int,
    membership: Mapping[str, Any],
    compaction: Mapping[str, Any],
    transcript_path: str | None,
) -> str:
    """Take a brief's ids and its segment's context; record its row, return its id."""
    identity.bind_transcript(session_id=key[1], model=None, client=key[0])
    if event_id is None:
        event_id = generate_ulid()
    recorder = Recorder(
        store=store,
        session_id=key[1],
        enabled=cfg.telemetry.enabled,
        worktree_root=caller.worktree_root,
        triggered_from="session_hook",
    )
    fields: dict[str, Any] = {
        "event_id": event_id,
        "session_id": key[1],
        "harness": key[0],
        "source": opened_by,
        "segment": view_segment if segment is None else segment,
        "ids": ids,
        "chars": chars,
        **extra,
        **membership,
        "rule": RULE,
        **compaction,
    }
    if transcript_path:
        fields["transcript_path"] = transcript_path
    recorder.record("session_brief", **fields)
    return event_id


def _note_brief_suppressed(
    store: Store,
    session: str,
    resolution: Resolution | None,
    selection: BriefSelection,
) -> None:
    """Take an empty selection; record `recall_suppressed` when it withheld records.

    Not on a store open for reading only (no key here, or its versions):
    the row would be refused, and the hook would show nothing at all,
    `keyless_notice` included. A full disk that refuses it stops nothing."""
    if not store.has_key or store.conn.execute("PRAGMA query_only").fetchone()[0]:
        return
    if selection.suppressed and resolution is not None:
        payload = {
            "surface": SESSION_BRIEF,
            "checkout": resolution.checkout,
            "caller_rule": resolution.rule,
            "suppressed": [dict(entry) for entry in selection.suppressed],
            "candidates": selection.candidates,
        }
        try:
            store.record_membership("recall_suppressed", payload, session=session)
        except sqlite3.OperationalError as exc:
            if not disk_refused(exc):
                raise
            log.warning("recall_suppressed not recorded: %s", exc)


def _print_brief(
    store: Store,
    state: RecallState,
    key: tuple[str, str],
    selection: BriefSelection,
    *,
    shown: Collection[str],
    now: datetime,
    event_id: str,
    probe: str,
    caller: Origin,
    record: partial[str],
    empty: HookResult,
    again: bool = False,
) -> HookResult:
    """Take the brief's selection; return it claimed, printed and recorded, or
    empty. With `again` the standing ids the segment has shown are printed too."""
    # The one store read before the print comes first, so that between
    # the claim and the row only pure functions and the recorder run: ids
    # the claim noted as shown are never left without their row by a read
    # that fails. The recorder raises when the row itself cannot land (a
    # state row, `events.Recorder.record`); the claim is then dropped
    # with the session's held state, which is read back from the log.
    layout = brief_layout(
        selection,
        disputed=disputed_marks(store.open_conflict_pairs()),
        shown=() if again else shown,
    )
    fits = set(layout.ids())
    try:
        in_time("session-start")
    except TooLate:
        state.forget(key)
        raise
    # The cooldown decides atomically: a concurrent prompt of the same
    # session may have shown some of these ids since `_open_brief_segment`
    # read the segment's view, and what the claim keeps is noted as shown
    # before anything is printed. An id that found no room is not claimed:
    # it was not shown.
    kept_standing, kept_work, segment = state.claim_brief(
        key,
        [memory.id for memory in selection.standing if memory.id in fits],
        [memory.id for memory in selection.work if memory.id in fits],
        now=now,
        event_id=event_id,
    )
    kept = {*kept_standing, *kept_work}
    if again:
        kept.update(memory.id for memory in selection.standing if memory.id in fits)
    standing = [memory for memory in selection.standing if memory.id in kept]
    work = [memory for memory in selection.work if memory.id in kept]
    omitted = [
        memory.id
        for memory in [*selection.standing, *selection.work]
        if (memory.id in shown and not again)
        or (memory.id in fits and memory.id not in kept)
    ]
    text = layout.text(kept)
    ids = [memory.id for memory in [*standing, *work]]
    if not text and not omitted:
        return empty
    try:
        record(
            ids,
            chars=len(text),
            extra={
                "standing": [memory.id for memory in standing],
                "work": [memory.id for memory in work],
                "values": [m.id for m in work if m.id in selection.values],
                "left_out": layout.left_out,
                "omitted": omitted,
                "probe_query": redact_query(probe),
                "ranked_by": selection.ranked_by,
                "rc3_admitted": _rc3_admitted(
                    [*standing, *work], caller, project_only=True
                ),
            },
            event_id=event_id,
            segment=segment,
        )
    except BaseException:
        state.forget(key)
        raise
    return HookResult(
        stdout=text,
        surface="session_brief",
        ids=tuple(ids),
        chars=len(text),
        rule=RULE,
        event_id=event_id,
    )


# ---------------------------------------------------------------------------
# The prompt recall
# ---------------------------------------------------------------------------


def clean_prompt(prompt: str) -> str:
    """The prompt as the probe reads it (`owner_prompt.probe_text`): every
    complete app envelope block removed (reminder blocks the app composes
    ahead of the typed text, a paste the owner handed over, an artifact
    view), then cut to `PROMPT_CUT_CHARS`.

    The recall review hashes a transcript row through this same function
    to find the prompt a delivery answered, so a prompt without an
    envelope block reads byte for byte as it did before the reminder
    rule, and the hashes the log already holds keep matching."""
    return probe_text(prompt)


@dataclass(frozen=True)
class RecallPointer:
    """One delivered candidate as the block renders it.

    `provenance` is the verified label; it is named on the line only when
    it is not ``local``. `remote_stamp` and `trust_unavailable` keep the
    two annotations the one-hit block carried (a synced record's stamp
    this host never made; a store opened without its key). The rule's
    provenance gate admits local, imported and synced records, so the first
    can be reached by a delivery and the second cannot, and the renderer
    keeps it so a widened gate cannot deliver such a record unannounced.

    `source` is the record's `source` when it is not the user's own
    statement (None for `explicit-statement`): the line names it, so a
    pointer to the model's own inference reads as one before it is
    opened."""

    id: str
    summary: str
    snippet: str
    provenance: str | None = None
    remote_stamp: bool = False
    trust_unavailable: bool = False
    disputed: str | None = None
    source: str | None = None
    changed: str | None = None


def _annotation(pointer: RecallPointer) -> str:
    if pointer.trust_unavailable:
        return "[provenance: unknown, key absent]"
    if pointer.provenance is not None and pointer.provenance != LOCAL:
        qualifier = ", unverified here" if pointer.remote_stamp else ""
        return f"[provenance: {pointer.provenance}{qualifier}]"
    return ""


def _core(text: str) -> str:
    """`text` without the ellipses a cut leaves at either end."""
    return text.strip("…").strip()


def _one_excerpt(
    pointer: RecallPointer, snippet: str | None
) -> tuple[RecallPointer, str | None]:
    """The pointer and snippet a line prints. The summary and the snippet
    are both cut from the body, so the line keeps one alone when it holds
    the other: the snippet in place of a summary it contains, nothing for
    a snippet the summary contains."""
    if snippet and _core(snippet) in pointer.summary:
        return pointer, None
    if snippet and _core(pointer.summary) in snippet:
        return replace(pointer, summary=snippet), None
    return pointer, snippet


def _recall_line(pointer: RecallPointer, snippet: str | None) -> str:
    """``<id> <summary> <annotations> | <snippet>``. The probe's coverage
    label is not printed: Stage A found it did not separate relevant
    records from irrelevant ones (see `RECALL_MAX_POINTERS`), and the
    lines come in rank order."""
    parts = [f"{pointer.id} {pointer.summary}"]
    annotation = _annotation(pointer)
    if annotation:
        parts.append(annotation)
    if pointer.disputed:
        parts.append(pointer.disputed)
    if pointer.changed:
        parts.append(f"[partly changed: {pointer.changed}]")
    if pointer.source:
        parts.append(f"[source: {pointer.source}]")
    line = " ".join(parts)
    return f"{line} | {snippet}" if snippet else line


def render_recall_block(pointers: Sequence[RecallPointer]) -> tuple[str, list[str]]:
    """The recall block and the ids it shows.

    The header line, then one line per pointer (`_recall_line`: the id,
    summary and annotations, then the query-biased snippet cut
    at `SNIPPET_CHARS` unless the summary holds it). Over
    `RECALL_CAP_CHARS` the snippets are cut first, from the last pointer
    back (a snippet that would fall under a dozen characters is dropped),
    then trailing pointers go. ``("", [])`` when nothing fits."""
    # The excerpts are settled once, before the cap cuts: a cut then only
    # ever shortens a snippet, so each line only shrinks.
    settled = [
        _one_excerpt(pointer, summarize(pointer.snippet, SNIPPET_CHARS) or None)
        for pointer in pointers
    ]
    kept = [pointer for pointer, _snippet in settled]
    snippets: list[str | None] = [snippet for _pointer, snippet in settled]

    def render() -> str:
        lines = [_recall_line(p, s) for p, s in zip(kept, snippets)]
        return "\n".join([_RECALL_HEADER, *lines])

    text = render()
    for index in range(len(kept) - 1, -1, -1):
        overflow = len(text) - RECALL_CAP_CHARS
        if overflow <= 0:
            break
        snippet = snippets[index]
        if snippet is None:
            continue
        target = len(snippet) - overflow
        snippets[index] = (
            summarize(snippet, target) if target >= _MIN_SNIPPET_CHARS else None
        )
        text = render()
    while kept and len(text) > RECALL_CAP_CHARS:
        kept.pop()
        snippets.pop()
        text = render()
    if not kept:
        return "", []
    return text, [pointer.id for pointer in kept]


def _seen_in_log(
    events: Iterable[dict[str, Any]],
    *,
    since: datetime,
    own_since: datetime,
    sessions: Collection[str],
    worktree_root: str | None,
    harness_session: str | None = None,
    renamed_at: datetime | None = None,
    shown: Collection[str] = (),
) -> set[str]:
    """The ids `shown` in the segment by either surface and the ones
    retrieved (a search, list or show hit), written or updated in it, from
    the log, less those whose text another session changed since.

    The rows are read in log order. An update of the content that is not
    this conversation's takes its id out, whatever the conversation saw
    before it, and a later sight puts it back: the row that showed an id of
    `shown`, a retrieval, its own update. An update of anything
    else about a record leaves the text the agent holds as it was.

    Two halves, the union the audit's retrieval shield counts
    (`audit._count_recent_retrievals`): events recorded under one of
    `sessions` (the harness session and the bridged server session) at
    or after `own_since`, and events stamped with the caller's worktree
    under any session at or after `since`, the segment's start. The two
    cuts differ for a session's first segment, which began when the
    session did, a moment no record may carry (a brief is recorded only
    when one was shown): the caller passes the idle window for its own
    sessions there, and the first sight of the session for the worktree
    half, which would otherwise reach back into an earlier conversation
    in the same checkout. The worktree half errs toward holding a pointer
    back: a concurrent session's retrieval in the same checkout counts.

    An event stamped with a harness session (`events.HARNESS_SESSION_FIELD`)
    is this conversation's, under the own cut, when the stamp names
    `harness_session` or its session is one of `sessions` (a server whose
    stamp predates a /clear, which the bridge joined) and it came at or
    after `renamed_at`, when this conversation took its id: what that
    server did before is another conversation's. Never by worktree: the
    two halves above are the bridge for events that carry no stamp."""
    seen = set(shown)
    for event in events:
        kind = event.get("kind")
        if kind not in _SEEN_KINDS and kind not in _SHOWN_FIELDS:
            continue
        stamp = parse_event_ts(event.get("ts"))
        if stamp is None:
            continue
        if isinstance(kind, str) and kind in _SHOWN_FIELDS:
            if (
                harness_session is not None
                and _session_of(event) == harness_session
                and agent_of(event) is None
                and stamp >= since
            ):
                # `shown` decides what was shown (a subagent's brief is taken
                # back out of it); the row says where in the log.
                ids = _str_ids(event.get(_SHOWN_FIELDS[kind]))
                seen.update(i for i in ids if i in shown)
            continue
        stamped = event.get(HARNESS_SESSION_FIELD)
        if isinstance(stamped, str) and stamped:
            # Another stamp joins through its session alone: a server
            # stamped with this window's id from before a /clear is in
            # `sessions` by the bridge, another window's never is.
            own = stamped == harness_session or (
                (event.get("session") or event.get("session_id")) in sessions
                and (renamed_at is None or stamp >= renamed_at)
            )
            here = False
        else:
            own = (event.get("session") or event.get("session_id")) in sessions
            here = (
                worktree_root is not None
                and event.get("worktree_root") == worktree_root
                and stamp >= since
            )
        if not ((own and stamp >= own_since) or here):
            if not own and wrote_text(event):
                seen.discard(event["id"])
            continue
        if kind in ("show", "write", "update"):
            # A refused write or update carries a status; a committed
            # update carries none, a committed write may say so.
            if kind != "show" and event.get("status", "committed") != "committed":
                continue
            memory_id = event.get("id")
            if isinstance(memory_id, str):
                seen.add(memory_id)
            continue
        seen.update(
            _str_ids(
                event.get("returned") or event.get("memory_ids") or event.get("hit_ids")
            )
        )
    return seen


def _wrote_text(event: Mapping[str, Any]) -> bool:
    """Whether `event` set a record's body: an update of it, or a write (a
    write of a memory that was there before rewrote it)."""
    return wrote_text(event)


def _set_part(event: Mapping[str, Any], part: str) -> bool:
    """Whether `event` set `part` of a record: its ``scopes`` or its
    ``links``, or, with none named, its text. A write that rewrote a memory set all."""
    if not part or event.get("kind") == "write":
        return _wrote_text(event)
    fields = event.get("fields")
    return (
        event.get("kind") == "update"
        and event.get("status", "committed") == "committed"
        and isinstance(fields, list)
        and part in fields
    )


def _is_own(
    event: Mapping[str, Any], session: str, harness_session: str | None
) -> bool:
    """Whether `event` was recorded under `session` or carries the stamp
    `harness_session`."""
    return event.get("session") == session or (
        harness_session is not None
        and event.get(HARNESS_SESSION_FIELD) == harness_session
    )


def written_by_another(
    events: Iterable[Mapping[str, Any]],
    memory_id: str,
    *,
    session: str,
    harness_session: str | None = None,
    part: str = "",
) -> bool:
    """Whether any of `events` set `part` of `memory_id` (`_set_part`) in
    another session: without one `changed_since_seen` is False, whatever else
    the log holds."""
    return any(
        event.get("id") == memory_id
        and _set_part(event, part)
        and not _is_own(event, session, harness_session)
        for event in events
    )


#: The rows `changed_since_seen` reads.
CHANGE_KINDS: frozenset[str] = _SEEN_KINDS.union(_SHOWN_FIELDS)


def changed_since_seen(
    events: Iterable[Mapping[str, Any]],
    memory_id: str,
    *,
    session: str,
    harness_session: str | None = None,
    hit_is_whole: bool = False,
    part: str = "",
) -> bool:
    """Whether another session changed `memory_id`'s text after this one
    last saw it, from the log in its order: what an edit made of the whole
    text would undo.

    A row is this session's when it was recorded under `session`, the
    server's own id for the request, or is stamped with `harness_session`.
    A `memory_show`, its write and its own edit of the text are sights of
    the whole of it, and so are a ``stale`` update, whose reply gave the
    text, and a search that expanded the memory. Any other hit carries a
    snippet: the whole text when that is short, which the caller says with
    `hit_is_whole` (of the text as it stands, the only one a hit after the
    last change can have shown), else a part that need not hold what was
    changed. A write refused for a rule quotes the rule and counts as such
    a hit: its hint has the call sent again to replace it. Such a hit, a pointer a hook showed and any other update of
    its own say that it knew the memory, not that it read the text as it
    then stood, so a change before one still counts. False for a session
    that never met the memory.

    A change's row is written in its own transaction and stands where the
    change does. A sight's is written after the text was read, and one that
    another session's change got ahead of is followed by a row that says so,
    ``overtaken``: what it showed may be the text from before.

    With `part` ``scopes`` or ``links`` the same is asked of that list, which
    an update replaces as it does the text. A `memory_show` and a ``stale``
    reply give both; no hit gives either."""
    known = changed = False
    for event in events:
        kind = event.get("kind")
        if isinstance(kind, str) and kind in _SHOWN_FIELDS:
            if harness_session is not None and event.get("session") == harness_session:
                known = known or memory_id in _str_ids(event.get(_SHOWN_FIELDS[kind]))
            continue
        named = _str_ids(
            event.get("id")
            or event.get("returned")
            or event.get("memory_ids")
            or event.get("hit_ids")
        )
        quoted = event.get("status") == "refused_standing" and memory_id in _str_ids(
            event.get("standing")
        )
        if kind not in _SEEN_KINDS or not (quoted or memory_id in named):
            continue
        wrote = _set_part(event, part)
        if not _is_own(event, session, harness_session):
            changed = changed or (known and wrote)
            continue
        if event.get("overtaken"):
            known = changed = True
            continue
        if kind in ("write", "update"):
            whole = (
                wrote
                or event.get("status") == "stale"
                or (quoted and hit_is_whole and not part)
            )
        else:
            whole = kind == "show" or (
                not part and (hit_is_whole or event.get("expanded_id") == memory_id)
            )
        if whole:
            changed = False
        known = True
    return changed


def read_before_own_edits(
    events: Iterable[Mapping[str, Any]],
    memory_id: str,
    *,
    session: str,
    harness_session: str | None = None,
    hit_is_whole: bool = False,
) -> int | None:
    """The ``seq`` of the row at which this session last read `memory_id`
    before it edited the text, when nothing gave it the text since; None
    when it has read the text as it stands, never read it, or did not edit
    it since. `events` are numbered (`Store.events_known_to`).

    One agent knows what it wrote. Agents that run at once in one
    conversation share its session, and what one of them wrote is here as
    much the session's own: only the row they both read from tells that a
    text may be made without it (`handlers.sight.leaves_out_own_edit`)."""
    edited = False
    for event in reversed(list(events)):
        kind = event.get("kind")
        if not _is_own(event, session, harness_session):
            continue
        returned = _str_ids(event.get("returned"))
        read = (
            (kind == "show" and event.get("id") == memory_id)
            or (kind == "search" and memory_id in returned)
            or (
                kind == "update"
                and event.get("status") == "stale"
                and event.get("id") == memory_id
            )
        )
        if read and edited:
            seq = event.get("seq")
            return seq if isinstance(seq, int) else None
        if read:
            # A hit with a part of the text is no sight of the edit.
            if (
                kind != "search"
                or hit_is_whole
                or event.get("expanded_id") == memory_id
            ):
                return None
        elif event.get("id") == memory_id and _wrote_text(event):
            edited = True
    return None


@hook_body("prompt")
def prompt_recall(
    *,
    prompt: str,
    session_id: str,
    harness: str | None = None,
    prompt_id: str | None = None,
    transcript_path: str | None = None,
    cwd: Path | None = None,
    origin: Origin | None = None,
    config: Config | None = None,
    store: Store | None = None,
    state: RecallState | None = None,
    now: datetime | None = None,
    posted: Mapping[str, Any] | None = None,
    resolution: Resolution | None = None,
) -> HookResult:
    """The UserPromptSubmit surface: probe the prompt and return up to
    three pointers, or nothing.

    The probe is the audit's (`_probe_message`) without its floor: the
    production pool (drawn under the POOL_PREFILTER admission of the same
    resolution, design 3.5, so a record no surface may deliver never takes
    a rank) and ranker over the owner's words as the one
    definition reads them (`owner_prompt.owner_text`: envelope blocks
    removed, cut to `PROMPT_CUT_CHARS`, the bytes the Stop probes and
    hashes for the same text), top three. Until rs-v7 the audit's
    content-token floor and acknowledgment gate held back a prompt of
    fewer than two content words or only acknowledgments (``no_signal``);
    ENG-115 found the top three of those as often relevant as the rest's.
    A memory whose lifetime has run out (`lifetimes`) is not ranked.
    A prompt the harness composed and no
    human typed (a task notification, a message from another session, a
    harness tag, a prompt that is only reminder blocks) is not probed and
    records nothing, so the segment keeps its ids for the prompt the
    owner types next. A ``no_signal`` report delivers nothing. Each of
    the top three hits is then a candidate, whatever its coverage label
    (rs-v6, RS-F7 part 0), held back with a reason when it is
    ``other_project`` (the admission does not admit its home,
    `Membership.admit_recall`, which names the relation on the entry and
    writes `recall_suppressed` when it withholds every hit),
    ``provenance`` (not local, imported or synced, or unverifiable),
    ``contradicted`` (an open contradiction) or ``seen_in_segment``
    (shown, retrieved, written or updated in this session segment, and its
    text not changed by another session since: `_seen_in_log`). A hit
    an admitted record supersedes is history (`in_force`, RS-F7 part 3):
    its head takes the slot, decided by its own gates, and the slot is
    held as ``superseded`` when the head is shown in its own slot, already
    taken, or seen in the segment, and as ``lapsed`` when the head's
    lifetime has run out. The line does not name the replaced or
    extending records: `memory_show` lists a record's links both ways. Until
    rs-v6 a hit was also held as ``low_relevance`` (not medium or high)
    and as ``segment_cap`` (the segment had had twelve deliveries). The
    probe's verdict and its retrieval shield do not gate delivery; the
    segment does.

    The switch names the admission (decision B21): under `prompt_recall =
    "project"` the PROMPT_RECALL surface, the caller's own project and
    nothing outside a project (design 3.5); under ``"everywhere"`` the
    unscoped search's, every project's records and the global ones, inside
    a project or outside one, never across a boundary and never an
    unresolved home, with the pool drawn under the same admission. The
    row names it (``admission``). Nothing for a caller whose resolution
    read nothing, is deferred or raised. A delivery is recorded as a `prompt_recall`
    event BEFORE the block is returned: it is a member of the audit's
    retrieval kinds, so the Stop audit of the same turn sees the
    delivery and reports ``ok`` rather than a silent miss.

    Before the probe the caller's membership is resolved
    (`location.resolve_hook`, or `resolution` when given). A caller
    nothing could be read for (INDETERMINATE) or whose HEAD or config is
    still being fetched (DEFERRED) is shown nothing from any project: the
    resolution wrote its row, and the result carries its line (L8, L9)
    and no pointer; a resolution that raised is shown nothing either.
    Where the daemon cannot read the caller's namespace
    the result carries the exchange's next question in ``membership``.

    From rs-v5 the row carries the caller's ``checkout`` and
    ``membership_rule`` (`_delivery_membership`) and ``rc3_admitted``
    (design 8.11): of the hits every gate but the admission passed, the
    ones rc3's rule would have delivered (`_rc3_admitted`; under
    ``"project"`` rc3's project test, under ``"everywhere"`` rc3's
    auto-scope), less any pointer the render or the cooldown dropped from
    this delivery."""
    resolved = _prompt_turn(
        HookResult.empty("prompt_recall"),
        prompt=prompt,
        session_id=session_id,
        harness=harness,
        prompt_id=prompt_id,
        transcript_path=transcript_path,
        cwd=cwd,
        origin=origin,
        config=config,
        store=store,
        now=now,
        posted=posted,
        resolution=resolution,
    )
    if isinstance(resolved, HookResult):
        told = resolved.stdout
        key = (harness or DEFAULT_HARNESS, str(session_id))
        if told and state is not None and not state.tell_once(key, told):
            return HookResult.empty("prompt_recall")
        return resolved
    turn, empty = resolved
    state = state if state is not None else RecallState()
    confirm_compaction(
        store=turn.store,
        state=state,
        key=turn.key,
        transcript_path=transcript_path,
        cfg=turn.cfg,
        triggered_from="prompt_hook",
        now=turn.now,
        origin=turn.caller,
    )
    view = state.segment(turn.store, turn.key, now=turn.now)
    own_since, recent, server_session, excluded_scopes = _prompt_window(turn, view)
    _settle_before_probe(turn, recent, server_session, excluded_scopes)
    report = _prompt_probe(turn, recent, server_session, excluded_scopes)

    def recorded_hold(cause: str, entries: Sequence[Mapping[str, str]]) -> HookResult:
        """Take why nothing was delivered; record it (`recall_held`), return empty."""
        _record_hold(turn, report, view.segment, cause, entries)
        return empty

    if report.verdict == "no_signal":
        return recorded_hold("no_signal", [])
    if not report.top_hits:
        return recorded_hold("no_hits", [])
    # The hits through the PROMPT_RECALL surface
    # (`Membership.admit_recall`, which writes `recall_suppressed` when it
    # withholds every one of them, design 4 failure 8).
    model = turn.admission.model
    if model is None or turn.resolution is None:
        return empty
    # This surface shows no rule of every project, which a session opens
    # with, so a memory that one replaced is held here and not left to it.
    replaced: list[dict[str, str]] = []
    if turn.surface == PROMPT_RECALL:
        gone = _standing.replaced_for_all(
            turn.store, [hit.id for hit in report.top_hits]
        )
        replaced = [
            {"id": hit.id, "reason": "superseded"}
            for hit in report.top_hits
            if hit.id in gone
        ]
        left = tuple(hit for hit in report.top_hits if hit.id not in gone)
        report = replace(report, top_hits=left)
    chosen, suppressed, rc3_candidates = _choose_hits(
        turn, report, view, model, turn.resolution, own_since=own_since, recent=recent
    )
    suppressed = [*replaced, *suppressed]
    if not chosen:
        return recorded_hold("every_hit_held", suppressed)
    # A chosen id the segment has shown is one another session changed since.
    state.show_again(turn.key, view, [memory.id for _hit, memory, _row, _f in chosen])
    return _deliver_recall(
        turn, report, state, chosen, suppressed, rc3_candidates, recorded_hold
    )


def _caller_resolution(
    resolution: Resolution | None,
    *,
    store: Store,
    cfg: Config,
    cwd: Path | None,
    origin: Origin | None,
    posted: Mapping[str, Any] | None,
    session_id: str,
) -> Resolution | Exchange | None:
    """Take the caller's resolution, if it holds one; return it or the hook's own."""
    caller_resolution: Resolution | Exchange | None = resolution
    if caller_resolution is None:
        caller_resolution = _resolve_caller(
            store=store,
            cfg=cfg,
            cwd=cwd,
            origin=origin,
            posted=posted,
            session_id=session_id,
        )
    return caller_resolution


def _prompt_turn(
    empty: HookResult,
    *,
    prompt: str,
    session_id: str,
    harness: str | None,
    prompt_id: str | None,
    transcript_path: str | None,
    cwd: Path | None,
    origin: Origin | None,
    config: Config | None,
    store: Store | None,
    now: datetime | None,
    posted: Mapping[str, Any] | None,
    resolution: Resolution | None,
) -> tuple[_PromptTurn, HookResult] | HookResult:
    """Take `prompt_recall`'s arguments; return (turn, empty) or an early answer."""
    cfg = config or load_config(None)
    mode = cfg.behavior.prompt_recall
    if mode not in ("project", "everywhere"):
        return empty
    if store is None:
        store = _open_store(cfg)
        if store is None:
            return empty
    query = owner_text(prompt)
    if query is None:
        # Not the owner's words: blank once the envelope blocks are gone,
        # or composed by the harness (a task notification, a message from
        # another session, a side-session note). No one asked anything, so
        # nothing is probed, recorded or claimed, and no id is held for the
        # rest of the segment on its account (RS-F1, RS-F5).
        return empty
    caller_resolution = _caller_resolution(
        resolution,
        store=store,
        cfg=cfg,
        cwd=cwd,
        origin=origin,
        posted=posted,
        session_id=str(session_id),
    )
    if isinstance(caller_resolution, Exchange):
        return HookResult(
            stdout="",
            surface="prompt_recall",
            membership={"ask": caller_resolution.to_reply()},
        )
    if caller_resolution is not None and caller_resolution.checkout is not None:
        # The user's words, whole, kept for this checkout in this process:
        # what a join of two projects must quote (design 8.8).
        whole = owner_text(prompt, cut=False)
        if whole:
            WORDS.remember(
                store.path, caller_resolution.checkout, whole, str(session_id)
            )
    # The admission the switch names (decision B21): the prompt recall's
    # own under "project", the unscoped search's under "everywhere".
    surface = PROMPT_RECALL if mode == "project" else SEARCH_UNSCOPED
    admission = admission_for(surface, store, caller_resolution)
    if admission.nothing is not None:
        # Nothing was read where the caller stands, or the read is
        # deferred, or the resolution raised: no surface admits anything,
        # and the origin columns never stand in. The resolution wrote its
        # row (`resolution_indeterminate`, `resolution_deferred`).
        said = "\n".join(caller_resolution.lines) if caller_resolution else ""
        return HookResult(stdout=said, surface="prompt_recall", chars=len(said))
    remint: Mapping[str, Any] | None = None
    if caller_resolution is not None and caller_resolution.remint_token:
        # The checkout's token is the client's to re-mint, in its own
        # namespace (design 3.3, E21 g); every answer below carries it.
        remint = {"remint": True}
        empty = replace(empty, membership=remint)
    now = now or utcnow()
    key = (harness or DEFAULT_HARNESS, str(session_id))
    # Same caller the Stop hook publishes (`hook.run_audit`), minus the
    # model: this hook fires before the assistant has answered.
    identity.bind_transcript(session_id=key[1], model=None, client=key[0])
    caller = origin if origin is not None else _origin.capture_caller(cwd)
    if surface == PROMPT_RECALL and not admission.in_project:
        # PROMPT_RECALL admits nothing for a caller outside any project
        # (design 3.5): nothing to probe for.
        return empty
    turn = _PromptTurn(
        store=store,
        cfg=cfg,
        mode=mode,
        query=query,
        resolution=caller_resolution,
        surface=surface,
        admission=admission,
        remint=remint,
        now=now,
        key=key,
        caller=caller,
        prompt_id=prompt_id,
        transcript_path=transcript_path,
    )
    return turn, empty


def _seen_in_segment(
    turn: _PromptTurn,
    view: SegmentView,
    own_since: datetime,
    recent: list[dict[str, Any]],
) -> set[str]:
    """Take the turn, its segment and log window; return the ids it has seen."""
    key, caller = turn.key, turn.caller
    sessions = {key[1]} | joined_sessions(
        recent, harness_session=key[1], worktree_root=caller.worktree_root
    )
    renamed = renames(recent).get(key[1])
    return _seen_in_log(
        turn.store.events_of_kinds(
            _SEEN_KINDS.union(_SHOWN_FIELDS), since=min(own_since, view.started_at)
        ),
        since=view.started_at,
        own_since=own_since,
        sessions=sessions,
        worktree_root=caller.worktree_root,
        harness_session=key[1],
        renamed_at=renamed[0] if renamed is not None else None,
        shown=view.shown,
    )


def _choose_hits(
    turn: _PromptTurn,
    report: MissReport,
    view: SegmentView,
    model: Membership,
    resolution: Resolution,
    *,
    own_since: datetime,
    recent: list[dict[str, Any]],
) -> tuple[list[_Chosen], list[dict[str, str]], list[Memory]]:
    """Take the probe's hits; return (chosen, held entries, rc3's candidates)."""
    store, admission = turn.store, turn.admission
    admitted = model.admit_recall(
        resolution,
        [hit.id for hit in report.top_hits],
        admission=turn.surface,
    )
    admitted_here = set(admitted.delivered)
    withheld = dict(admitted.suppressed)
    seen = _seen_in_segment(turn, view, own_since, recent)
    hit_ids = [hit.id for hit in report.top_hits]
    # What is in force (RS-F7 part 3): an admitted hit some admitted
    # record supersedes yields its slot to its head; a head shown in its
    # own slot, or already in the segment, holds the slot (``superseded``),
    # and so does one this surface may not show (`_PromptTurn.replacing`).
    forced = in_force(
        store, [rid for rid in hit_ids if rid in admitted_here], turn.replacing
    )
    own = {
        entry.id for entry in forced.values() if not entry.history and not entry.held
    }
    wanted = list(dict.fromkeys([*hit_ids, *(entry.id for entry in forced.values())]))
    memories = {memory.id: memory for memory in store.load_many(wanted)}
    trust = store.trust_rows(wanted)
    # Written after an outside call and not yet confirmed (`outside_input`):
    # held back, as a record of another label is.
    outside = store.outside_withheld(wanted)
    contradicted = _unless_standing(store, admission, store.contradicted_at(wanted))
    # The probe ranked no lapsed memory (`recall_settle._live_pool`); a head
    # it did not rank may be one.
    heads = [
        memories[entry.id]
        for entry in forced.values()
        if entry.history and entry.id in memories and entry.id not in hit_ids
    ]
    lapsed = lapsed_ids(store, heads, now=turn.now)
    chosen: list[_Chosen] = []
    suppressed: list[dict[str, str]] = []
    # The hits every gate but the admission passes, in rank order: the
    # candidates rc3's rule is asked about for the rc3_admitted column
    # (design 8.11), so the column differs from the delivery by the
    # admission alone.
    rc3_candidates: list[Memory] = []

    def gate(memory: Memory, row: TrustRow | None) -> str | None:
        if row is None or row.provenance not in _DELIVERED_PROVENANCE:
            return "provenance"
        if memory.id in outside:
            return "outside_input"
        if _contradiction_open(memory, contradicted):
            return "contradicted"
        if memory.id in seen:
            return "seen_in_segment"
        if memory.id in lapsed:
            return "lapsed"
        return None

    for hit in report.top_hits:
        memory = memories.get(hit.id)
        if memory is None:
            continue
        row = trust.get(hit.id) if trust is not None else None
        held = gate(memory, row)
        if held is None and len(rc3_candidates) < RECALL_MAX_POINTERS:
            rc3_candidates.append(memory)
        forced_entry = forced.get(hit.id)
        if forced_entry is not None and forced_entry.held:
            # The slot's record is held out of force (ENG-200): the hit
            # itself, or the head it yields to.
            held = "held"
        elif forced_entry is not None and forced_entry.history:
            # The hit is history: the slot is its head's, and the head's
            # own gates decide it.
            head_id = forced_entry.id
            memory = memories.get(head_id)
            row = trust.get(head_id) if trust is not None else None
            if (
                memory is None
                or head_id in own
                or head_id in seen
                or any(taken.id == head_id for _hit, taken, _row, _f in chosen)
                or not admission.admits_id(head_id)
            ):
                held = "superseded"
            else:
                held = gate(memory, row)
        reason: str | None = None
        relation: str | None = None
        if hit.id not in admitted_here:
            reason = "other_project"
            relation = withheld.get(hit.id)
        elif held is not None:
            reason = held
        elif len(chosen) >= RECALL_MAX_POINTERS:
            continue
        if reason is not None:
            entry = {"id": hit.id, "reason": reason}
            if relation is not None:
                entry["relation"] = relation
            suppressed.append(entry)
            continue
        assert row is not None and memory is not None
        chosen.append((hit, memory, row, forced_entry))
    return chosen, suppressed, rc3_candidates


def _deliver_recall(
    turn: _PromptTurn,
    report: MissReport,
    state: RecallState,
    chosen: list[_Chosen],
    suppressed: list[dict[str, str]],
    rc3_candidates: list[Memory],
    hold: Callable[[str, Sequence[Mapping[str, str]]], HookResult],
) -> HookResult:
    """Take the chosen hits; return the block claimed and recorded, or a hold."""
    marks = disputed_marks(turn.store.open_conflict_pairs())
    changed = changed_since(turn.store, [f for *_, f in chosen if f is not None])
    pointers = [
        RecallPointer(
            id=memory.id,
            summary=summarize(memory.body),
            # The query's snippet is the hit's text; a head that took the
            # slot is named by its summary alone.
            snippet=hit.snippet if memory.id == hit.id else "",
            provenance=row.provenance,
            disputed=marks.get(memory.id),
            changed=changed.get(memory.id),
            source=(None if memory.source is Source.EXPLICIT else memory.source.value),
        )
        for hit, memory, row, _forced in chosen
    ]
    block, shown_ids = render_recall_block(pointers)
    if not shown_ids:
        return hold(
            "nothing_rendered", [{"id": p.id, "reason": "cap"} for p in pointers]
        )
    in_time("prompt")
    # The cooldown decides atomically: a concurrent prompt of the same
    # session may have shown some of these ids since `prompt_recall` read
    # the segment's view.
    event_id = generate_ulid()
    claimed, segment = state.claim_delivery(
        turn.key, shown_ids, now=turn.now, event_id=event_id
    )
    if not claimed:
        return hold(
            "segment_claimed",
            [{"id": memory_id, "reason": "seen_in_segment"} for memory_id in shown_ids],
        )
    if claimed != shown_ids:
        kept = set(claimed)
        block, shown_ids = render_recall_block([p for p in pointers if p.id in kept])
        if not shown_ids:
            return hold(
                "nothing_rendered",
                [{"id": p.id, "reason": "cap"} for p in pointers if p.id in kept],
            )
    fields = _record_delivery(
        turn,
        report,
        state,
        block=block,
        shown_ids=shown_ids,
        event_id=event_id,
        segment=segment,
        chosen=chosen,
        suppressed=suppressed,
        rc3_candidates=rc3_candidates,
    )
    return HookResult(
        stdout=block,
        surface="prompt_recall",
        ids=tuple(shown_ids),
        chars=len(block),
        rule=RULE,
        event_id=str(fields["event_id"]),
        membership=turn.remint,
    )
