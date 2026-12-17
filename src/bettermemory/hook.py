"""Client-side hook entry points: the Stop-hook turn audit and the
UserPromptSubmit prompt recall — one probe, two moments.

The audit MCP tool (`memory_audit_turn`) needs to fire after every
assistant turn to populate silent-miss telemetry. The model is
supposed to invoke it via its tool surface, but in practice it
forgets — the audit's value is opt-in-on-top-of-opt-in. The natural
distribution point is a Claude Code Stop hook: the harness invokes
a CLI on the user's machine at the end of every turn, before
control returns to the user.

This module is the thin CLI surface those hooks wire to. The Stop
half (`main` / `run_audit`) reads Claude Code's Stop hook payload
from stdin (`{session_id, transcript_path, cwd, hook_event_name}`),
parses the transcript JSONL to find the latest user message and
assistant response, and calls `audit.probe_for_miss` against the
store identified by `BETTERMEMORY_DIR` (or the usual resolution
rules). The UserPromptSubmit half (`prompt_main` /
`run_prompt_recall`) runs the SAME probe over the prompt being
submitted — before the turn, via the shared `_probe_message` — and,
where the Stop hook would later have flagged a silent miss, prints a
score-gated pointer block that Claude Code injects into the model's
context instead. For years the probe computed "was memory needed
this turn?" every turn and wrote the answer to the log after the
fact; the recall half is that same answer delivered while it can
still change the turn.

Cross-process limitation: the model and the hook run in different
processes, so the hook can't share the model's in-memory
SessionState. It CAN share the event log on disk — the audit
function only needs the session id and a list of recent events to
decide whether the model retrieved memory this turn. The session
id is carried in the Stop hook payload; recent events are read
from `.events.jsonl`.

Session-disabled scopes: the hook reconstructs them from the event
log rather than the model's in-memory `SessionState` (which it can't
see across the process boundary). `memory_scope_disable` /
`memory_scope_enable` already append `scope_disable` / `scope_enable`
events stamped with the MCP server's stable per-process session id,
so the hook replays those toggles for the *current in-process server
session* and feeds the net set into the probe as `excluded_scopes` —
the same shield the in-process `memory_audit_turn` applies. A turn the
user framed as "unrelated to project X" is therefore no longer
false-flagged as a silent miss here. See `_disabled_scopes_from_events`.
Stop-hook events still carry `triggered_from="stop_hook"` so
downstream rollups can distinguish the two sources.

Reset-on-restart eventually holds, but not atomically. A restarted
server mints a fresh session id with no scope toggles under it yet —
but `_latest_in_process_session` anchors to the *most recent
non-stop-hook event*, which is still the PRIOR session until the new
server writes its first in-process event. During that gap window the
prior session's `scope_disable` events keep being replayed, so a stale
disable can shield a real miss until the new server's first in-process
tool call flips the anchor. The bias is conservative (over-suppress)
and self-correcting.

Residual divergence (two cases, opposite directions):
- Concurrent sessions: the anchor prefers the latest in-process event
  stamped with THIS hook's `worktree_root`, so a concurrent session in
  a DIFFERENT worktree no longer hijacks it — that hijack flipped the
  verdict in both directions (the foreign session's search *shielding*
  this window's real miss, and the foreign session's unrelated events
  *unshielding* a turn that searched correctly — anti-conservative
  over-flagging). The retrieval shield additionally counts any
  in-window retrieval stamped with this worktree REGARDLESS of session
  (`audit._count_recent_retrievals`), so a concurrent session in the
  SAME worktree — or a mid-conversation server restart flipping the
  anchor — can no longer orphan this window's own search and re-fire a
  false miss. What remains: the disabled-scope replay is still
  single-session-anchored (reset-on-restart is load-bearing there), so
  a same-worktree concurrent session can anchor the OTHER session's
  scope toggles; and logs with no stamped match for this worktree
  (legacy events, server outside a git checkout) fall back to
  latest-any session matching, where both directions are still
  possible.
- Rotation bound: the event read is window-aware (`iter_events_window`
  prepends the newest rotated segment when the active log doesn't cover
  the attribution window), so a single mid-window rotation no longer
  hides this turn's `search` / `scope_disable` events. The residual
  loss needs TWO rotations inside one window — a `scope_disable` that
  rotates beyond the newest segment while its session is still live is
  lost and the shielded miss RE-FIRES — biases toward *over-flagging*.
Both are narrow and match the single-active-server deployment.

Failure mode: the hook must never block the turn end. Every error
path is caught and exit code is forced to 0 so a parser hiccup or
a missing transcript doesn't surface as a Claude Code error banner.
The user can `bettermemory audit-turn --transcript-path ...` for a
loud version if they want to debug.

Trust boundary: `transcript_path` comes from Claude Code's Stop
hook payload, not from the model. We still defensively resolve
and `is_file()`-check the path before reading — the hook runs in
the user's process context, so a misconfigured upstream hook that
mutates the payload shouldn't be able to coax us into reading an
arbitrary file. The contents go nowhere observable even on
mis-feed (the JSONL parser drops anything that isn't a
user/assistant message), but the read itself is a surface worth
narrowing.
"""

from __future__ import annotations

import dataclasses
import json
import sys
from pathlib import Path
from typing import Any

from ._fsutil import bounded_stream_read, bounded_tail_read
from .attribution import attribute_uses
from .audit import (
    ATTRIBUTION_LOOKBACK_SECONDS,
    REAUDIT_DEDUP_WINDOW_SECONDS,
    MissReport,
    is_duplicate_audit,
    probe_for_miss,
    prompt_recall_fields,
    search_miss_fields,
    turn_audited_fields,
)
from .config import Config, load_config
from .events import Recorder, redact_query
from .events import iter_events_window
from .external_input import UNCONFIRMED_LABEL
from .external_input import unconfirmed as unconfirmed_external
from .models import utcnow
from . import identity
from .origin import Origin, capture as capture_origin
from .store import MemoryNotFoundError, Store, TombstonedError
from .time_utils import parse_event_ts


# Wall-clock window the hook attributes against. A retrieval older
# than this is considered settled — a prior turn's hook run settled
# it at that turn's end, or the in-process fallback (held behind the
# wall-clock floor mirroring this window) has fired, so attributing
# to a stale retrieval would risk double-counting. Wide enough to
# cover normal conversational pauses, narrow enough to focus on the
# current turn. The constant
# itself lives in `audit.py` (round 88) so the production search
# handler's endorsement tally can share the exact window without
# importing this module; the module-local alias keeps every existing
# in-file reference (and the historical name) intact.
_ATTRIBUTION_LOOKBACK_SECONDS = ATTRIBUTION_LOOKBACK_SECONDS

# Cap the transcript read to the trailing 1 MiB. The hook only needs the
# latest user + assistant message, which sit at the tail of an append-only
# JSONL log; older content is irrelevant for this turn. Reading the whole
# file was a real OOM vector on long Claude Code sessions (transcripts grow
# to hundreds of MB in extended pairing sessions). The cap mirrors the
# `_TRANSCRIPT_READ_CAP_BYTES` constant in consolidate.py and is enforced
# at byte granularity (not character) so multibyte UTF-8 can't bypass it.
_TRANSCRIPT_TAIL_READ_BYTES = 1_048_576

# `type="user"` transcript rows the human never typed. Claude Code records
# background task notifications, slash-command bookkeeping, harness stdout
# wrappers, and system reminders as user rows whose content opens with one
# of these envelope tags (task-notification rows carry NO metadata flag, so
# a content-prefix check is the only available discriminator). Skill and
# command expansions additionally carry `isMeta: true` at the row level —
# `_extract_last_exchange` checks that flag separately. On either signal
# the reverse walk skips the row and keeps walking: the human's message is
# typically a few rows earlier in the tail.
_SYNTHETIC_USER_PREFIXES = (
    "<task-notification>",
    "<command-name>",
    "<command-message>",
    "<local-command-stdout>",
    "<local-command-caveat>",
    "<system-reminder>",
)

# Cap the Stop-hook stdin payload. Claude Code emits a small JSON object
# (`session_id`, `transcript_path`, `cwd`, `hook_event_name`) — well under
# 1 KB in practice. 64 KB leaves five orders of magnitude of headroom for
# any sensible payload while bounding a misbehaving pipe writer's blast
# radius. Without this cap the hook process would buffer the entire pipe
# into memory before `json.loads` got a chance to reject. An oversized
# payload is treated as a malformed input — the hook silently no-ops,
# same contract as a bad JSON payload. The UserPromptSubmit payload adds
# the raw `prompt` text; Claude Code caps prompts well under this bound,
# and an over-cap payload no-ops identically (no recall beats a blocked
# prompt).
_STDIN_PAYLOAD_CAP_BYTES = 64 * 1024

# `triggered_from` values stamped by OUT-OF-PROCESS writers — the two
# client-side hooks, which record under Claude Code's transcript session
# id rather than the server's `sess_<hex>`. `_latest_in_process_session`
# must skip every member when recovering the live server session: the
# bridge's premise is "the newest event not written by a hook was
# written by the in-process server", and a `prompt_recall` row admitted
# as an anchor would hand the shield a transcript id that matches no
# server-emitted retrieval event, silently killing it (the same
# structurally-dead-shield failure the `retrieval_session_id` bridge
# exists to prevent). `audit._VALID_TRIGGERED_FROM` cross-references
# this set; extend both together. `session_capture` is the third
# out-of-process writer: `bettermemory capture` records its writes under
# the captured transcript's session id, from a process that is not the
# server.
_OUT_OF_PROCESS_TRIGGERS: frozenset[str] = frozenset(
    {"stop_hook", "prompt_hook", "session_capture"}
)


def _read_payload(stdin_text: str) -> dict[str, Any]:
    """Parse the Stop hook stdin JSON. Tolerate whitespace and
    trailing newlines. Returns an empty dict if the payload is empty
    or malformed — the caller treats that as "nothing to audit"."""
    raw = stdin_text.strip()
    if not raw:
        return {}
    try:
        loaded = json.loads(raw)
    except json.JSONDecodeError:
        return {}
    return loaded if isinstance(loaded, dict) else {}


def _extract_last_exchange(
    transcript_path: Path,
) -> tuple[str | None, str | None, str | None]:
    """Walk the transcript JSONL backwards to find the latest user
    message, the latest assistant response, and the model that
    produced it.

    Returns `(user_message, assistant_response, model)`. Any field is
    None when not found. Defensive against malformed lines — a
    single bad JSON line doesn't abort the whole parse.

    `model` is read off the newest assistant row's `message.model`
    (e.g. "claude-sonnet-5") — captured even when that row carries no
    text blocks (a tool-use-only stop), since any assistant row of the
    turn identifies the model. The MCP channel carries no model
    identity at all, so this transcript read is the ONLY place in the
    system that can attribute telemetry per-model; `run_audit` stamps
    it onto the events it emits as `client_model`.

    Format reference (Claude Code transcript schema, observed
    May 2026): one JSON object per line. User messages carry
    `{"type": "user", "message": {"content": "<string>"}}`; assistant
    messages carry `{"type": "assistant", "message": {"content":
    [<content blocks>]}}` where the content blocks each have a
    `type` field ("text" / "thinking" / "tool_use" / …). We
    concatenate text-block bodies for the response surface.

    Synthetic user rows (observed June 2026): transcripts also record
    payloads the human never typed as `type="user"` rows — background
    `<task-notification>` bodies, `<command-name>`/`<local-command-*>`
    bookkeeping, `<system-reminder>` injections, slash-command/skill
    expansions (those carry `isMeta: true`), and occasional empty
    strings. Accepting them verbatim made the audit probe (and the
    proposals extractor, whose contract is "only the user's own words
    are mined") run on harness text whenever such a row landed after
    the human's message. The walk skips those rows and keeps going —
    the human's message is usually a few rows earlier. If nothing
    human-looking is in the tail, `user` stays None and the hook
    no-ops, the same fail-quiet contract as before.
    """
    user: str | None = None
    assistant: str | None = None
    model: str | None = None
    # `bounded_tail_read` handles the seek-to-end + partial-line-discard +
    # unseekable-stream fallback. The latest user+assistant pair sits at
    # the tail of an append-only JSONL, so the head is uninteresting and
    # would risk loading hundreds of MB of session history into memory.
    try:
        chunk = bounded_tail_read(transcript_path, _TRANSCRIPT_TAIL_READ_BYTES)
    except OSError:
        return None, None, None
    text = chunk.decode("utf-8", errors="replace")

    # Walk lines in reverse — the most recent user/assistant come
    # last. Stop once we have both.
    #
    # split("\n"), NOT splitlines(): the JSONL framing contract is
    # bytes-level \n, while splitlines() also breaks on U+2028/U+2029/
    # U+0085 — characters that are legal RAW inside JSON strings and
    # that real serializers emit unescaped (Node's JSON.stringify,
    # Python's json.dumps(ensure_ascii=False)). A transcript row whose
    # content carried one shattered into fragments that all failed
    # json.loads and were silently skipped, so the reverse walk
    # anchored on an OLDER exchange: the audit probed a stale user
    # message and attribution matched against a stale reply. The
    # strip() below already handles \r remnants and the trailing empty
    # piece a terminal \n produces.
    for line in reversed(text.split("\n")):
        line = line.strip()
        if not line:
            continue
        try:
            row = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(row, dict):
            continue
        row_type = row.get("type")
        message = row.get("message")
        if not isinstance(message, dict):
            continue
        if row_type == "assistant":
            if model is None:
                raw_model = message.get("model")
                if isinstance(raw_model, str) and raw_model:
                    model = raw_model
            if assistant is None:
                assistant = _flatten_assistant_content(message.get("content"))
        elif user is None and row_type == "user":
            # Harness-injected rows: skill/command expansions are stamped
            # `isMeta: true` at the row level. Keep walking — the human's
            # message sits below the expansion.
            if row.get("isMeta"):
                continue
            content = message.get("content")
            candidate: str | None = None
            if isinstance(content, str):
                candidate = content
            elif isinstance(content, list):
                candidate = _flatten_assistant_content(content)
            if candidate is None or not candidate.strip():
                # Empty/whitespace-only user rows occur in real
                # transcripts; capturing one used to silently drop the
                # whole audit at main()'s `if not user`. Keep walking.
                continue
            if candidate.lstrip().startswith(_SYNTHETIC_USER_PREFIXES):
                # Envelope-tagged synthetic payload (see the constant's
                # comment) — not the user's words. Keep walking.
                continue
            user = candidate
        if user is not None and assistant is not None:
            break
    return user, assistant, model


def _flatten_assistant_content(content: Any) -> str | None:
    """Pull text out of an assistant content list. Returns None if
    nothing useful is found. Skips thinking blocks and tool-use
    blocks — the audit cares about text the model showed the user."""
    if not isinstance(content, list):
        return None
    parts: list[str] = []
    for block in content:
        if not isinstance(block, dict):
            continue
        if block.get("type") == "text":
            text = block.get("text")
            if isinstance(text, str) and text:
                parts.append(text)
    if not parts:
        return None
    return "\n".join(parts)


def _probe_message(
    *,
    cfg: Config,
    root: Path,
    store: Store,
    user_message: str,
    session_id: str,
    server_session: str | None,
    caller_origin: Origin,
    excluded_scopes: set[str],
    recent: list[dict[str, Any]],
) -> MissReport:
    """The one probe both hooks run: production pool, production
    ranking inputs, `probe_for_miss`, nothing else.

    Shared by `run_audit` (Stop — the after-the-fact audit) and
    `run_prompt_recall` (UserPromptSubmit — the same verdict computed
    before the turn, delivered instead of logged). One body because
    the two callers MUST agree: the recall path's promise is "injects
    exactly where the audit would have flagged a silent miss", and two
    hand-kept copies of this plumbing would let the promise drift the
    first time one of them was retuned.
    """
    from .handlers.search import (
        default_search_width,
        ranking_events_window_seconds,
        resolve_ranking_inputs,
        resolve_search_pool,
    )

    # Candidate pool: production's, not an unconditional `load_all()`.
    # `resolve_search_pool` is the same helper `memory_search` builds its
    # pool with — the FTS prefilter above `_INDEX_THRESHOLD_DEFAULT`, the
    # cap-starvation guard, and the BM25 corpus-statistics provider that
    # capped slice needs. Probing the whole corpus instead ranked a
    # strict SUPERSET of what the model's retrieval could reach, and the
    # miss verdict reads only the rank-1 hit, so a memory production's
    # prefilter would have dropped could take that slot and decide the
    # verdict on its own. The filters handed here are the ones
    # `probe_for_miss` re-applies inside `run_search` (it derives the
    # repo/worktree pair from `caller_origin` exactly this way), so the
    # document frequencies price exactly the collection about to be
    # ranked. `min_survivors` is the width of a DEFAULT `memory_search`
    # (`default_search_width` — the config knob under the same clamp a
    # request goes through, NOT the raw knob, which `config.py` never
    # range-checks), not the probe's `_TOP_HITS_RETAINED`: the starvation
    # guard has to fire on the same slices a default-width retrieval's
    # would. It does NOT track a wider or narrower REQUEST — there is no
    # request on this path, and `resolve_search_pool` records what that
    # leaves open.
    #
    # `probe_pool` is deliberately NOT named `memories`: it is a capped,
    # query-biased SEARCH pool, and anything downstream that wants the
    # store's size (the auto-consolidate bounded-store guard in
    # `run_audit`) must load the active set itself.
    probe_pool = resolve_search_pool(
        store,
        user_message,
        excluded_scopes=excluded_scopes,
        repo_filter=caller_origin.repo,
        worktree_filter=caller_origin.worktree_root,
        min_survivors=default_search_width(cfg.behavior),
    )
    # Config-driven ranking inputs: the SAME `RankingInputs` the
    # production search handler threads
    # (`handlers.search.resolve_ranking_inputs`), so the probe cannot
    # rank on a different set of factors than the model's actual
    # retrieval would have. That covers both usage-aware directions —
    # `endorsement_boost` nudges applied memories up, `outcome_demotion`
    # slides recently ignored/contradicted ones down — plus the recency
    # half-life. Threading only the endorsement half was a
    # telemetry-honesty bug in both directions, because the miss verdict
    # reads ONLY the rank-1 hit: a memory production had demoted out of
    # the top slot still held rank 1 here (masked miss), and the hit
    # production's demotion promoted instead was never the one this
    # probe judged (phantom miss).
    #
    # The event read is issued HERE, not inside the helper, and is
    # separately scoped — NOT the dedup-widened `recent` the caller
    # read (`REAUDIT_DEDUP_WINDOW_SECONDS`, 3600s). `recent` is a
    # coverage read for the dedup / shield / attribution consumers,
    # each of which applies its own narrower cutoff. The tallies
    # enforce their own cutoffs too, so the width here is about
    # matching production's ROTATION-PROOFING rather than bounding a
    # count: `ranking_events_window_seconds` returns 600s with
    # endorsement alone (narrower than `recent`) and the full 30-day
    # negative window once demotion is on (wider), and returns None
    # when neither flag is set — the default-config path, which pays
    # no read at all.
    tally_window = ranking_events_window_seconds(cfg.behavior)
    tally_events: list[dict[str, Any]] | None = None
    if tally_window is not None and probe_pool.memories:
        tally_events = list(iter_events_window(root, tally_window))
    ranking = resolve_ranking_inputs(
        root, probe_pool.memories, cfg.behavior, now=utcnow(), events=tally_events
    )
    return probe_for_miss(
        probe_pool.memories,
        user_message,
        recent_events=recent,
        session_id=session_id,
        retrieval_session_id=server_session,
        now=utcnow(),
        # The probe's "did the model already retrieve this turn?" shield
        # must use the same wall-clock definition of "this turn" as the
        # attribution pass at the Stop hook — the Stop hook fires at turn
        # END, so a tool-heavy turn easily outlives a short window.
        # Pre-fix this hardcoded 60s while attribution used 600s: any
        # turn longer than a minute aged its own search event out of the
        # shield and emitted a false `search_miss`. 600s is also the
        # ceiling the MCP handler clamps `lookback_seconds` to; the
        # wider window's bias is conservative (over-suppress), matching
        # the project's stance on miss-signal noise. The recall path
        # inherits the same window deliberately: a `prompt_recall` event
        # is itself a retrieval kind, so one delivered recall suppresses
        # the next injection for this window — the anti-spam bound is
        # this constant, not a separate knob.
        lookback_seconds=_ATTRIBUTION_LOOKBACK_SECONDS,
        caller_origin=caller_origin,
        excluded_scopes=excluded_scopes,
        mode=cfg.behavior.search_mode or "hybrid",
        half_life_days=ranking.half_life_days,
        applied_by_id=ranking.applied_by_id,
        negative_by_id=ranking.negative_by_id,
        rescue_expansion=ranking.rescue_expansion,
        conversational=ranking.conversational,
        corpus_stats_provider=probe_pool.corpus_stats_provider,
    )


def run_audit(
    *,
    user_message: str,
    assistant_response: str | None,
    session_id: str,
    client_model: str | None = None,
    config: Config | None = None,
    dry_run: bool = False,
) -> dict[str, Any]:
    """Pure-function entry point: given a user message and session
    id, run the probe and emit events. Returns a small dict suitable
    for JSON dumping. Side effects (event-log writes) only happen
    when there's something to report and the probe runs cleanly.

    `client_model` is the transcript-derived model id (see
    `_extract_last_exchange`); stamped as `client_model` on the
    `turn_audited` / `search_miss` / `use` events this hook emits so
    eval can slice telemetry per-model. None (unknown) omits the
    field.

    `dry_run` computes the audit and returns the same dict while writing
    NOTHING to the event log. It exists because the manual invocation
    path is a debugging affordance whose side effects are not obvious
    from its name: `audit-turn` SETTLES this turn's pending retrievals,
    so running it by hand to inspect a store mutates that store's usage
    telemetry. Worse, a caller-supplied `--session-id` also defeats the
    settlement dedup — `_emit_hook_attributions` builds
    `used_session_ids` from the retrieval session and the supplied id,
    while prior hook attributions were recorded under the REAL
    transcript id, so a fabricated id hides them and already-settled
    retrievals settle a second time. That happened: on 2026-09-16 a
    read-only review agent ran `--session-id doctor-probe-ro-audit` and
    re-settled 17 of 23 ids, against a documented invariant of exactly
    one applied event per retrieval. The dedup is deliberately NOT
    widened across sessions to paper over this — two sessions can
    legitimately retrieve the same memory, and suppressing one would
    under-attribute real work. Inspection gets a dry run instead."""
    cfg = config or load_config(None)
    if dry_run:
        # Expressed as a telemetry override rather than a flag on the
        # Recorder call, for two reasons. It IS the same thing a user
        # who set `[telemetry] enabled = false` gets, scoped to one
        # invocation — so every `record` short-circuits at one switch
        # instead of a conditional at each emit site, where a missed
        # branch would hide. And it keeps `enabled=cfg.telemetry.enabled`
        # a literal attribute chain, which `test_events` AST-walks every
        # Recorder construction to require: that guard exists so
        # `[telemetry] enabled = false` cannot be bypassed anywhere, and
        # a computed expression here would have had to be allowlisted,
        # weakening it for the module's other Recorder too.
        cfg = dataclasses.replace(
            cfg, telemetry=dataclasses.replace(cfg.telemetry, enabled=False)
        )
    root = cfg.resolved_directory()
    store = Store(root)
    # Window-aware read: rotation archives the ENTIRE active log at a
    # moment independent of turn boundaries, so a turn that straddles a
    # rotation would lose its own `search` / `scope_disable` events
    # from a plain active-log read and re-fire as a false miss.
    # `iter_events_window` prepends the newest rotated segment whenever
    # the active log doesn't cover the requested window, so every
    # consumer of `recent` below (the retrieval shield, the disabled-
    # scope replay, the pending-retrieval attribution) sees the full
    # window across a single rotation. The request asks for the WIDEST
    # window any consumer needs — the re-audit dedup's
    # `REAUDIT_DEDUP_WINDOW_SECONDS` — which is a coverage request, not
    # a filter: the reader yields the whole active log either way, and
    # every time-scoped consumer (the retrieval shield, the attribution
    # pass) applies its own narrower cutoff internally. The usage-aware
    # ranking tallies are deliberately NOT consumers: they issue their
    # own read at production's width, which under `outcome_demotion` is
    # wider than this one.
    recent = list(iter_events_window(root, REAUDIT_DEDUP_WINDOW_SECONDS))
    # The hook reads a transcript, not the wire: publish its caller so
    # the events below carry `actor` (client, transcript-derived model,
    # transcript id as the session — every value declared, the principal
    # stays None) beside the top-level `client_model` eval slices on.
    identity.bind_transcript(session_id=session_id, model=client_model)
    # Capture once; reused for the probe's auto-scope and stamped on the
    # hook's events so episode_handoff can worktree-match this turn's
    # session (queue #28). The hook runs as a fresh process in the
    # turn's cwd, so this reflects the user's working repo. When git
    # could not be asked (`caller_origin.git_indeterminate`) the nulls
    # below mean "unknown", not "nowhere": the two shields that key on
    # `worktree_root` then match every window, which errs toward
    # suppressing a miss, and `probe_for_miss` declines to declare one
    # outright (`suppressed_by="origin_indeterminate"`).
    caller_origin = capture_origin()
    # Reconstruct the session-disabled scope set from the event log so the
    # probe shields the same scopes the in-process audit would. Without
    # this, a scope the user disabled via `memory_scope_disable` (e.g.
    # "this is unrelated to project X") would still produce silent-miss
    # flags here, since the hook can't read the server's in-memory state.
    excluded_scopes = _disabled_scopes_from_events(
        recent, worktree_root=caller_origin.worktree_root
    )
    # The probe's retrieval shield ("did the model already search this
    # turn?") must match the server's session id, not this hook's
    # `session_id` (which is Claude Code's transcript id — a different id
    # space from the server's `sess_<hex>`). Bridge to the live in-process
    # server session the same way `_disabled_scopes_from_events` and
    # `_emit_hook_attributions` do; the probe falls back to `session_id`
    # when no in-process session is on record. Without this, the shield was
    # structurally dead in the Stop hook and every searched-then-continued
    # turn could still emit a `search_miss`. Anchored to this hook's
    # worktree so a concurrent window's server can't hijack the bridge
    # (see `_latest_in_process_session`).
    server_session = _latest_in_process_session(
        recent, worktree_root=caller_origin.worktree_root
    )
    report = _probe_message(
        cfg=cfg,
        root=root,
        store=store,
        user_message=user_message,
        session_id=session_id,
        server_session=server_session,
        caller_origin=caller_origin,
        excluded_scopes=excluded_scopes,
        recent=recent,
    )
    # Emit the audit event so cadence is visible even when there's
    # nothing to flag — matches the MCP handler's discipline. Honour
    # the same `telemetry.enabled` / `telemetry.max_bytes` config
    # the server-side recorder reads, so a user who opted out of
    # event logging doesn't see the hook silently override that
    # choice on every Stop event.
    recorder = Recorder(
        root=root,
        session_id=session_id,
        enabled=cfg.telemetry.enabled,
        max_bytes=cfg.telemetry.max_bytes,
        log_queries_verbatim=cfg.telemetry.log_queries_verbatim,
        worktree_root=caller_origin.worktree_root,
    )
    # `turn_audited` / `search_miss` field sets come from the shared
    # builders in `audit.py`, so the Stop hook and the in-process MCP
    # handler (`_handlers._advance_turn`) cannot drift — the 2.6.4
    # audit found them already diverged. `triggered_from="stop_hook"`
    # tags the source.
    #
    # Re-audit dedup: a long autonomous turn stops many times with the
    # same last user message, and each stop used to re-probe and
    # re-flag it (7 identical `search_miss` events from one ship-go
    # message on the 2026-07-03 dogfood log). A repeat still records
    # `turn_audited` — with `repeat=True`, so cadence stays observable
    # and eval/health can exclude it — but never a second
    # `search_miss`. The hash is computed with the production
    # `redact_query` so it compares equal to what the Recorder wrote.
    probe_mode = cfg.behavior.search_mode or "hybrid"
    repeat = is_duplicate_audit(
        recent,
        session_id=session_id,
        probe_query_hash=redact_query(user_message)["hash"],
        probe_query_text=user_message,
        now=utcnow(),
    )
    recorder.record(
        "turn_audited",
        **turn_audited_fields(
            report,
            session_id=session_id,
            probe_mode=probe_mode,
            assistant_present=assistant_response is not None,
            triggered_from="stop_hook",
            repeat=repeat,
            client_model=client_model,
        ),
    )
    if report.is_miss and not repeat:
        recorder.record(
            "search_miss",
            **search_miss_fields(
                report,
                session_id=session_id,
                triggered_from="stop_hook",
                client_model=client_model,
            ),
        )

    # Post-hoc use settlement — the turn's end is the semantically
    # correct place to decide what happened to this turn's retrievals.
    # Two tiers per pending retrieval:
    #
    # 1. ATTRIBUTION: phrase/containment-match recently-retrieved
    #    memories' bodies against the reply text; a match records
    #    `applied` with the matched sentence as the excerpt and
    #    `attribution="hook"` — the same shape an explicit model
    #    record_use would have produced.
    # 2. AUTO-FALLBACK: everything retrieved-but-unmatched records the
    #    plain `applied, auto=True, attribution="auto"` event HERE, at
    #    turn end. The in-process auto-commit used to own this and
    #    fired mid-turn (its clock is handler entries, and a tool-heavy
    #    turn advances it fast), which marked retrievals used before
    #    the reply even existed — starving tier 1 of everything it
    #    would have matched. `session.consume_old_tokens` now holds the
    #    in-process fallback behind a wall-clock floor
    #    (`AUTO_COMMIT_MIN_AGE_SECONDS`) so this hook settles first;
    #    the in-process path remains the fallback for hookless
    #    deployments. `_advance_turn` reads these events off the log
    #    and purges the matching in-memory tokens, so each retrieval
    #    generates one applied event total.
    if assistant_response:
        _emit_hook_attributions(
            store=store,
            recorder=recorder,
            recent_events=recent,
            session_id=session_id,
            assistant_response=assistant_response,
            worktree_root=caller_origin.worktree_root,
            client_model=client_model,
        )

    # Opt-in self-improving loop. Run the structurally-safe consolidation
    # subset (conservative dedup + non-destructive demote), debounced, at
    # turn end. Gated on `telemetry.enabled` because the event log is BOTH
    # the debounce clock AND the audit trail — no log means no reviewable
    # record, so we refuse to auto-mutate. Imported lazily so users who
    # haven't opted in never pay consolidate's (semantic/health/search)
    # import cost on every Stop event. Isolated in try/except so a
    # consolidate hiccup can neither block the turn end nor drop the audit
    # result above.
    if cfg.consolidate.auto_apply and cfg.telemetry.enabled:
        try:
            from .consolidate import run_auto_consolidate

            # No `memories=`: the only list this function holds is
            # `probe_pool.memories`, a capped query-biased SEARCH pool,
            # and the argument feeds the BOUNDED safety guard, which
            # reads `len()` as the store's active-set size. Handing it
            # the pool would cap the measured size at `_PREFILTER_CAP`
            # and run the unattended O(N²) dedup on exactly the
            # oversized stores the guard exists to defer. Passing None
            # makes `run_auto_consolidate` load the active set itself —
            # a cost paid only when the debounce says the pass is due,
            # i.e. at most once per `auto_apply_interval_hours`.
            run_auto_consolidate(
                store,
                recorder=recorder,
                session_id=session_id,
                interval_hours=cfg.consolidate.auto_apply_interval_hours,
                max_memories=cfg.consolidate.auto_apply_max_memories,
                now=utcnow(),
            )
        except Exception as exc:  # noqa: BLE001 — hook must never block turn end
            print(f"bettermemory auto-consolidate: {exc}", file=sys.stderr)

    # Opt-in write-reflex closure (the capture half of the self-improving
    # loop). Scan this turn's user message for durable-looking statements
    # the model didn't write and queue them as inert, review-gated
    # proposals for the `memory_proposals` tool. Imported lazily so users
    # who haven't opted in pay nothing per turn; best-effort so it can
    # never block the turn end. No telemetry gate — the proposal queue is
    # its own file and proposals are inert until the model reviews them;
    # the recorded event is best-effort observability only. Stands down
    # while session capture is on: capture reads the same messages, and
    # what it keeps it writes through the gates rather than queueing.
    if cfg.proposals.auto_propose and not cfg.capture.enabled:
        try:
            from .proposals import propose_from_exchange

            proposed = propose_from_exchange(
                root,
                user_text=user_message,
                max_pending=cfg.proposals.max_pending,
                now=utcnow(),
            )
            if proposed:
                recorder.record(
                    "proposals_enqueued",
                    count=len(proposed),
                    session_id=session_id,
                    triggered_from="stop_hook",
                )
        except Exception as exc:  # noqa: BLE001 — hook must never block turn end
            print(f"bettermemory proposals: {exc}", file=sys.stderr)

    return report.to_dict()


# Ceiling on the rendered recall block. The snippet is already
# query-window-bounded by the search layer (~200 chars) and the block
# injects exactly one hit, so a typical render sits near 700 chars; the
# cap is the guard against a pathological scope list or a future edit
# quietly turning a pointer into a payload. Enforced by bounding the
# two caller-data parts — the scope list to its own cap below, the
# snippet to the room the bounded frame leaves — never the
# instructions: a recall whose "verify before relying" line got cut
# would be worse than no recall.
_RECALL_BLOCK_CAP_CHARS = 1_200

# The scope list's bound inside the block. Scopes are caller data with
# no schema-side length cap, and they live in the FRAME the snippet
# math measures around — so without their own bound a pathological
# list pushes the whole block past the ceiling no matter how hard the
# snippet is cut. Whole scope names only; the dropped tail is marked
# with an ellipsis.
_RECALL_SCOPES_CAP_CHARS = 200


def _render_recall_block(
    report: MissReport,
    *,
    provenance: str | None = None,
    remote_stamp: bool = False,
    trust_unavailable: bool = False,
    external: bool = False,
) -> str:
    """Render the injected context block for a miss-verdict report.

    `external` marks a top hit written after outside input and not yet
    confirmed by the owner (`external_input.py`): the pointer names the
    label and the snippet is withheld, since a snippet is body text
    delivered without a tool call.

    `provenance` is the index's label for the top hit (schema v7). It is
    rendered as a `[provenance: <label>]` suffix on the pointer line only
    when it is known and not `local`: this block is the one delivery that
    reaches the model without a tool call, so a record that did not enter
    through the store's own paths announces itself here, while a local
    record adds nothing to the common case. `remote_stamp` (schema v8)
    adds `unverified here` inside the same bracket when the record is
    synced, carries a verification stamp, and this host never verified
    it: the trust rule `memory_show` will report as `"remote"`, named at
    the pointer so the model reads the fetch it is told to make. The
    suffix lives in the frame the snippet math measures around, so the
    snippet absorbs its few bytes under the block cap.

    One hit only — the verdict reads only rank 1 (`THRESHOLD_RULE_V1`),
    so rank 1 is the only hit the ~2%-of-turns fire rate was measured
    for; injecting the rank 2-3 hits would widen delivery beyond the
    measured rule exactly the way the dropped w1/w2 label-widening
    candidates were measured NOT to earn.

    The block is a POINTER, not a payload: id + scopes + the
    query-biased snippet that cleared the bar, plus the verify-first
    instruction. Full bodies are deliberately not injected — the read
    path's staleness machinery (path drift, claim drift, verdicts)
    lives on `memory_show` / `memory_search`, and a body delivered
    around it would be the one read surface in the product that skips
    verification. The model is told to fetch; the fetch carries the
    signals.
    """
    hit = report.top_hits[0]
    scopes = ", ".join(hit.scopes)
    if len(scopes) > _RECALL_SCOPES_CAP_CHARS:
        kept: list[str] = []
        for scope in hit.scopes:
            if len(", ".join([*kept, scope])) > _RECALL_SCOPES_CAP_CHARS:
                break
            kept.append(scope)
        scopes = (", ".join(kept) + ", …") if kept else "…"
    snippet = " ".join(hit.snippet.split())
    if external:
        snippet = "(snippet withheld until the owner confirms this memory)"
    pointer = f"- {hit.id} [{scopes}]"
    if trust_unavailable:
        # The index could not be read, so the label is not "local by
        # default": this is the one delivery that reaches the model
        # without a tool call, and a record of unknown provenance must
        # announce itself here exactly as an `unaccounted` one does.
        pointer += " [provenance: unknown, index unreadable]"
    elif provenance is not None and provenance != "local":
        qualifier = ", unverified here" if remote_stamp else ""
        pointer += f" [provenance: {provenance}{qualifier}]"
    if external:
        pointer += f" [{UNCONFIRMED_LABEL}]"
    frame = (
        "bettermemory recall (score-gated: a stored memory ranks high for "
        "this prompt; most turns get no injection):\n"
        f"{pointer}\n"
        '  "{snippet}"\n'
        "Verify before relying: memory_show(id) carries the full body and "
        "staleness verdict, and say so when it shapes the reply. "
        'Irrelevant? memory_record_use([id], outcome="ignored") tunes '
        "this down."
    )
    overhead = len(frame) - len("{snippet}")
    room = _RECALL_BLOCK_CAP_CHARS - overhead
    if len(snippet) > room:
        snippet = snippet[: max(room - 1, 0)].rstrip() + "…"
    return frame.replace("{snippet}", snippet)


def _carries_a_stamp(store: Store, memory_id: str) -> bool:
    """Whether the file behind `memory_id` carries a `last_verified_at`.
    One file read, paid only on a delivery whose top hit is `synced` with
    no local verification (the trust rule's remaining condition); a
    record that vanished or cannot be read reads as unstamped."""
    try:
        return store.load_one(memory_id).last_verified_at is not None
    except Exception:
        return False


def _unconfirmed_external(store: Store, memory_id: str) -> bool:
    """Whether the record behind `memory_id` carries an unconfirmed
    external-input label. One file read, paid only on a delivery; a
    record that cannot be read reads as labelled, because the label
    withholds and an unknown must not lift it."""
    try:
        return unconfirmed_external(store.load_one(memory_id))
    except Exception:  # noqa: BLE001 — a hook never raises on a read
        return True


def run_prompt_recall(
    *,
    prompt: str,
    session_id: str,
    config: Config | None = None,
) -> str | None:
    """UserPromptSubmit entry point: probe the submitted prompt and, on
    a would-be silent miss, return the context block to inject (None
    otherwise — the caller prints nothing and Claude Code adds nothing).

    This is `run_audit`'s verdict computed BEFORE the turn instead of
    after it. Same pool, same ranking inputs, same threshold rule, same
    shields (`_probe_message` is shared code, not a parallel
    implementation). It fires on two lanes:

    - the classic would-be `search_miss` (`delivered_reason="miss"`) —
      exactly where the Stop hook would otherwise have flagged; and
    - under `[behavior] recall_in_project` (default on), the
      project-cohort turns the audit deliberately declines to flag
      (`delivered_reason="project_cohort"`): the caller stands in the
      repo the top hit was written from, so no memory_search was
      *owed* — but the memory itself (decisions, run state, rulings)
      is not in the source tree, and dogfood measured ~95% of
      replayable misses in this cohort. The audit's suppression stays;
      only delivery widens.

    The founding don't-pollute-generic-answers stance is carried by the
    bar (v1 top-1 "high" plus the retrieval/creation/ack shields), not
    by opt-in; the historical miss-lane-only firing rate was ~2% of
    audited turns (docs/eval-results.md), and the project-cohort lane's
    rate is measured per-store from the `delivered_reason` slice of
    `prompt_recall` events.

    On a miss this records a `prompt_recall` event BEFORE returning the
    block. The event is load-bearing twice over: it is a member of
    `audit._RETRIEVAL_EVENT_KINDS`, so the Stop hook's audit of this
    same turn sees the delivery and reports `ok` (a delivered pointer
    is not a SILENT miss), and it carries the full `MissHit` shapes so
    delivered recalls stay replayable under future threshold rules
    exactly like flagged misses. Same-worktree suppression rides the
    same membership: a second high-scoring prompt within the
    attribution window after a delivery probes `ok`, which is the
    anti-spam bound.

    Honesty note on the one shield asymmetry: the retrieval shield asks
    "was memory retrieved in the last 600s", and at prompt time every
    such event belongs to a PREVIOUS turn — so a session actively using
    memory gets no injections. That is the conservative direction
    (over-suppress), deliberate, and cheap: a session with a live
    retrieval reflex doesn't need prodding.

    Telemetry config is honoured the same way `run_audit` honours it:
    with `telemetry.enabled = false` the Recorder drops the event, and
    the block is NOT injected — an unlogged injection would be
    invisible to the Stop-hook shield and re-flagged as a miss, and a
    delivery lane that can't be measured shouldn't fire at all.
    """
    cfg = config or load_config(None)
    if not cfg.behavior.prompt_recall or not cfg.telemetry.enabled:
        return None
    root = cfg.resolved_directory()
    if not root.exists():
        return None
    store = Store(root)
    recent = list(iter_events_window(root, REAUDIT_DEDUP_WINDOW_SECONDS))
    # Same caller the Stop hook publishes (`run_audit`), minus the model
    # — this hook fires before the assistant has answered.
    identity.bind_transcript(session_id=session_id, model=None)
    caller_origin = capture_origin()
    if caller_origin.git_indeterminate:
        # Delivery is scope-gated on the caller's repo and worktree, and
        # git could not say what they are. A null repo here would open
        # the auto-scope filter to every project's memories on a prompt
        # that asked for none of them, and the scope-toggle replay to
        # every concurrent window's toggles. No delivery is the only
        # honest answer; the Stop-hook audit reads the same origin and
        # declines to call the turn a miss for the same reason.
        return None
    excluded_scopes = _disabled_scopes_from_events(
        recent, worktree_root=caller_origin.worktree_root
    )
    server_session = _latest_in_process_session(
        recent, worktree_root=caller_origin.worktree_root
    )
    report = _probe_message(
        cfg=cfg,
        root=root,
        store=store,
        user_message=prompt,
        session_id=session_id,
        server_session=server_session,
        caller_origin=caller_origin,
        excluded_scopes=excluded_scopes,
        recent=recent,
    )
    if report.is_miss:
        delivered_reason = "miss"
    elif cfg.behavior.recall_in_project and report.suppressed_by == "project_cohort":
        delivered_reason = "project_cohort"
    else:
        return None
    # One index read for the top hit's provenance label; lazy import
    # because this path runs on every prompt submission and the SQLite
    # module is only needed once a delivery is actually happening.
    from . import index as _index

    top_hit = report.top_hits[0]
    rows = _index.trust_for(root, [top_hit.id])
    trust = rows.get(top_hit.id) if rows is not None else None
    provenance = trust.provenance if trust is not None else None
    remote_stamp = (
        trust is not None
        and trust.provenance == "synced"
        and trust.verified_locally_at is None
        and _carries_a_stamp(store, top_hit.id)
    )
    block = _render_recall_block(
        report,
        provenance=provenance,
        remote_stamp=remote_stamp,
        trust_unavailable=rows is None,
        external=_unconfirmed_external(store, top_hit.id),
    )
    recorder = Recorder(
        root=root,
        session_id=session_id,
        enabled=cfg.telemetry.enabled,
        max_bytes=cfg.telemetry.max_bytes,
        log_queries_verbatim=cfg.telemetry.log_queries_verbatim,
        worktree_root=caller_origin.worktree_root,
    )
    recorder.record(
        "prompt_recall",
        **prompt_recall_fields(
            report,
            session_id=session_id,
            probe_mode=cfg.behavior.search_mode or "hybrid",
            injected_chars=len(block),
            delivered_reason=delivered_reason,
        ),
    )
    return block


def prompt_main(argv: list[str] | None = None) -> int:
    """CLI entry point wired into `bettermemory prompt-recall`.

    Reads the Claude Code UserPromptSubmit payload from stdin
    (`{session_id, transcript_path, cwd, hook_event_name, prompt}`),
    and prints the recall block to stdout when — and only when — the
    probe verdict is a would-be miss. Claude Code injects stdout
    verbatim into the model's context; empty stdout adds nothing.
    `--prompt` / `--session-id` drive it manually for debugging.

    Always exits 0 — this hook runs on EVERY prompt submission, ahead
    of the model seeing the prompt, so a failure here is strictly
    worse than a missing recall. Errors go to stderr and are swallowed
    at the exit code, mirroring `main`.
    """
    import argparse

    parser = argparse.ArgumentParser(
        prog="bettermemory prompt-recall",
        description="Score-gated memory recall for a just-submitted prompt.",
    )
    parser.add_argument(
        "--prompt",
        type=str,
        default=None,
        help="Prompt text to probe. When omitted, read from the "
        "UserPromptSubmit hook stdin payload.",
    )
    parser.add_argument(
        "--session-id",
        type=str,
        default=None,
        help="Session id for event correlation. When omitted, read "
        "from the UserPromptSubmit hook stdin payload.",
    )
    args = parser.parse_args(argv)

    try:
        payload: dict[str, Any] = {}
        if args.prompt is None or args.session_id is None:
            # Same bounded read + silent-no-op contract as `main`; see
            # the `_STDIN_PAYLOAD_CAP_BYTES` comment.
            try:
                raw_payload = bounded_stream_read(
                    sys.stdin.buffer, _STDIN_PAYLOAD_CAP_BYTES
                )
            except ValueError:
                return 0
            payload = _read_payload(raw_payload.decode("utf-8", errors="replace"))

        prompt = args.prompt if args.prompt is not None else payload.get("prompt")
        session_id = args.session_id or payload.get("session_id")
        if not prompt or not isinstance(prompt, str) or not session_id:
            return 0

        block = run_prompt_recall(prompt=prompt, session_id=str(session_id))
        if block:
            print(block, file=sys.stdout)
            sys.stdout.flush()
    except Exception as exc:  # noqa: BLE001 — hook must never block a prompt
        print(f"bettermemory prompt-recall: {exc}", file=sys.stderr)
    return 0


def _disabled_scopes_from_events(
    events: list[dict[str, Any]],
    *,
    worktree_root: str | None = None,
) -> set[str]:
    """Reconstruct the session-disabled scope set from the event log.

    `memory_scope_disable` / `memory_scope_enable` append `scope_disable`
    / `scope_enable` events stamped with the MCP server's stable
    per-process session id. The Stop hook runs in a separate process and
    can't read the server's in-memory `SessionState.disabled_scopes`, but
    it CAN replay those events off disk.

    The replay is anchored to the *current in-process server session* —
    the session id of the most recent event that did NOT originate from a
    Stop hook (see `_latest_in_process_session`; `worktree_root` is this
    hook's worktree, threaded through so a concurrent session in another
    worktree can't hijack the anchor and leak its scope toggles into this
    window's probe exclusions). Anchoring this way is what preserves
    reset-on-restart semantics: a restarted server mints a fresh session
    id and has emitted no scope toggles under it yet, so the
    reconstructed set is empty until the user disables a scope again —
    mirroring the in-memory state the server itself reset on startup.

    Returns the net disabled set: each `scope_disable` adds, each later
    `scope_enable` removes, walked in chronological (append) order. Empty
    when no in-process session is found or it toggled no scopes.
    """
    server_session = _latest_in_process_session(events, worktree_root=worktree_root)
    if server_session is None:
        return set()
    disabled: set[str] = set()
    for event in events:
        # Canonical-first session lookup with legacy fallback — same
        # discipline `_pending_retrievals` uses.
        if (event.get("session") or event.get("session_id")) != server_session:
            continue
        kind = event.get("kind")
        if kind not in ("scope_disable", "scope_enable"):
            continue
        scope = event.get("scope")
        if not isinstance(scope, str):
            continue
        if kind == "scope_disable":
            disabled.add(scope)
        else:
            disabled.discard(scope)
    return disabled


def _latest_in_process_session(
    events: list[dict[str, Any]],
    *,
    worktree_root: str | None = None,
) -> str | None:
    """Session id of the most recent in-process event, or None.

    In-process MCP tool calls and the client-side hooks write to the
    same event log under different session-id spaces (the server's
    `sess_<hex>` vs. Claude Code's transcript session id). Hook events
    tag `triggered_from` with a member of `_OUT_OF_PROCESS_TRIGGERS`
    (`"stop_hook"` for the Stop hook, `"prompt_hook"` for the
    UserPromptSubmit recall); everything else is in-process. The last
    such event identifies the live server session whose disabled-scope
    toggles the hook should honour. `events` is in chronological (append)
    order, so the latest match is found by walking in reverse.

    `worktree_root` makes the anchor concurrency-safe: the store and
    event log are shared across ALL projects and processes, so with two
    concurrent Claude Code windows the latest event frequently belongs
    to the OTHER window's server — which used to hijack the anchor and
    flip the audit verdict both ways (the foreign session's search
    shielding this window's miss; the foreign session's unrelated events
    unshielding a turn that searched correctly). The server-side
    Recorder already stamps `worktree_root` on every in-process event,
    so when the hook's own worktree is known we prefer the latest event
    whose stamp matches it. When no stamped match exists (legacy logs
    written before the stamp shipped, a server running outside any git
    checkout, or the restart gap before this worktree's server writes
    its first event) we fall back to the latest-any behaviour, which
    preserves the documented reset-on-restart semantics.
    """
    fallback: str | None = None
    for event in reversed(events):
        if event.get("triggered_from") in _OUT_OF_PROCESS_TRIGGERS:
            continue
        session = event.get("session") or event.get("session_id")
        if not isinstance(session, str):
            continue
        if worktree_root is None or event.get("worktree_root") == worktree_root:
            return session
        if fallback is None:
            fallback = session
    return fallback


def _emit_hook_attributions(
    *,
    store: Store,
    recorder: Recorder,
    recent_events: list[dict[str, Any]],
    session_id: str,
    assistant_response: str,
    worktree_root: str | None = None,
    client_model: str | None = None,
) -> None:
    """Settle this turn's pending retrievals: emit attributed `applied`
    events for reply-matched memories and the plain auto-fallback
    `applied` for the rest.

    `pending` is the set of memory_ids retrieved (via `search`, `show`,
    or `list`/`list_active`) within the lookback window, MINUS ids that
    already have any
    `use` event in the same window — those have either been explicitly
    recorded by the model or auto-committed already, and re-attributing
    would double-count. The matcher's heuristics (≥6-token, ≥30-char,
    stopword-filtered candidate sentences) cap false positives; the
    "no-already-used" filter caps double-counting.

    Session-id bridge (load-bearing): `session_id` is the Claude Code
    transcript id, but the in-process MCP server wrote its `search`/`show`/
    `use` events under a DIFFERENT id space (`sess_<hex>`). Filtering
    retrievals by the transcript id — as this did before — never matched
    them, so `pending` was always empty and the hook NEVER attributed in
    production (only the single-id-space test fixtures passed). Bridge to
    the live in-process session the same way `_disabled_scopes_from_events`
    does. Retrievals are matched on that server session; the use-dedup set
    spans BOTH ids, because model/auto `use` events live under the server
    session while prior-turn hook attributions were recorded under the
    transcript id (this hook's own Recorder uses `session_id`).
    `worktree_root` is this hook's worktree, threaded into the anchor so
    a concurrent window's server can't claim the attribution session.
    """
    server_session = _latest_in_process_session(
        recent_events, worktree_root=worktree_root
    )
    retrieval_session = server_session or session_id
    pending = _pending_retrievals(
        recent_events,
        retrieval_session_id=retrieval_session,
        used_session_ids={retrieval_session, session_id},
        lookback_seconds=_ATTRIBUTION_LOOKBACK_SECONDS,
    )
    if not pending:
        return
    bodies: dict[str, str] = {}
    # Sorted iteration: `pending` is a set, and both event payloads
    # below inherit this order — deterministic ids keep the log
    # reproducible across runs (same discipline as consume_old_tokens).
    for memory_id in sorted(pending):
        try:
            memory = store.load_one(memory_id)
        except (MemoryNotFoundError, TombstonedError):
            # Memory disappeared between retrieval and end-of-turn —
            # nothing to attribute against. Skip silently.
            continue
        bodies[memory_id] = memory.body
    if not bodies:
        return
    matches = attribute_uses(bodies, assistant_response)
    if matches:
        fields: dict[str, Any] = {
            "ids": [m.memory_id for m in matches],
            "outcome": "applied",
            "auto": False,
            "attribution": "hook",
            "claim_excerpts": [m.claim_excerpt for m in matches],
            "triggered_from": "stop_hook",
        }
        if client_model is not None:
            fields["client_model"] = client_model
        recorder.record("use", **fields)
    # Auto-fallback for the retrieved-but-unmatched remainder — the
    # turn is over, the reply exists, and these memories demonstrably
    # did not shape it verbatim or by containment. Settling them NOW
    # (instead of the in-process ~2-turn TTL, which fired mid-turn and
    # starved the matcher) is the whole point of the wall-clock floor
    # in `session.consume_old_tokens`. Same event shape the in-process
    # fallback emits, so every downstream consumer (eval's
    # auto/explicit split, health's endorsement ratio, the
    # `_already_recorded_pending_ids` purge) reads it identically.
    matched_ids = {m.memory_id for m in matches}
    unmatched = [mid for mid in bodies if mid not in matched_ids]
    if unmatched:
        auto_fields: dict[str, Any] = {
            "ids": unmatched,
            "outcome": "applied",
            "auto": True,
            "attribution": "auto",
            "triggered_from": "stop_hook",
        }
        if client_model is not None:
            auto_fields["client_model"] = client_model
        recorder.record("use", **auto_fields)


def _pending_retrievals(
    events: list[dict[str, Any]],
    *,
    retrieval_session_id: str,
    used_session_ids: set[str],
    lookback_seconds: int,
) -> set[str]:
    """Memory_ids retrieved within the lookback window that have NOT yet
    been recorded via `record_use`.

    A retrieval is the `search`/`list`/`list_active` event's `returned`
    list or the `show` event's `id` — a `memory_list` surfaces ids the
    same way a search does, so listed ids are eligible for attribution
    too. A `use` event for the same id within the window counts as
    already-recorded and removes the id from the pending set. This
    approximates the in-process SessionState's `pending_use_tokens` from
    the event log alone, which is what the hook has access to.

    The session filter is SPLIT by event kind to bridge the two id
    spaces (see `_emit_hook_attributions`): `search`/`show`/`list`
    retrievals are matched on `retrieval_session_id` (the in-process
    server session that actually wrote them), while `use` dedup events
    are matched on `used_session_ids` (the server session AND the
    transcript id, since prior-turn hook attributions live under the
    latter).
    """
    cutoff_ts = utcnow().timestamp() - lookback_seconds
    retrieved: set[str] = set()
    used: set[str] = set()
    for event in events:
        ts = parse_event_ts(event.get("ts"))
        if ts is None or ts.timestamp() < cutoff_ts:
            continue
        # Canonical-first session lookup with legacy fallback — same
        # discipline 70e41a4 established for llm.py.
        session = event.get("session") or event.get("session_id")
        kind = event.get("kind")
        if kind in ("search", "list", "list_active"):
            # `list`/`list_active` (memory_list) surfaces memory ids exactly
            # like a `search` hit — the `memory_list` handler in
            # `src/bettermemory/handlers/list_active.py` records the
            # ids under the same `returned` field name precisely so the
            # attribution pass and the probe's shield read one shape. Treat
            # them on the same branch so memories seen only via a listing are
            # eligible for hook attribution; the probe shield in audit.py
            # already groups these kinds the same way.
            if session != retrieval_session_id:
                continue
            # Legacy fallback: pre-2.6.3 search archives wrote
            # `memory_ids`, test fixtures used `hit_ids`. Read canonical,
            # fall back to either.
            returned = (
                event.get("returned")
                or event.get("memory_ids")
                or event.get("hit_ids")
                or []
            )
            if isinstance(returned, list):
                for mid in returned:
                    if isinstance(mid, str):
                        retrieved.add(mid)
        elif kind == "show":
            if session != retrieval_session_id:
                continue
            mid = event.get("id")
            if isinstance(mid, str):
                retrieved.add(mid)
        elif kind == "use":
            if session not in used_session_ids:
                continue
            # Legacy fallback for `memory_ids` — same class as above.
            ids = event.get("ids") or event.get("memory_ids") or []
            if isinstance(ids, list):
                for mid in ids:
                    if isinstance(mid, str):
                        used.add(mid)
    return retrieved - used


def _capture_checkpoint(session_id: object, transcript_path: Path) -> None:
    """Session capture's turn-end half (`capture_hook.on_stop`): register
    the session and start a checkpoint capture when one is due. Riding
    this hook rather than a Stop hook of its own saves a process start on
    every turn. Isolated, so a capture problem can never cost the audit.
    Imported lazily: `capture` imports this module."""
    try:
        from .capture_hook import on_stop

        on_stop(load_config(None), session_id, transcript_path)
    except Exception as exc:  # noqa: BLE001 — hook must never block turn end
        print(f"bettermemory capture: {exc}", file=sys.stderr)


def main(argv: list[str] | None = None) -> int:
    """CLI entry point wired into `bettermemory audit-turn`.

    Defaults to reading the Claude Code Stop hook payload from
    stdin. Use `--transcript-path` + `--session-id` to drive the
    audit manually for debugging.

    Always exits 0 — a hook must never break the turn-end pipeline.
    Errors are logged to stderr but swallowed at the exit code.
    """
    import argparse

    parser = argparse.ArgumentParser(
        prog="bettermemory audit-turn",
        description="Run a silent-miss audit for the just-completed turn.",
    )
    parser.add_argument(
        "--transcript-path",
        type=str,
        default=None,
        help="Path to the Claude Code transcript JSONL. When omitted, "
        "read the path from the Stop hook stdin payload.",
    )
    parser.add_argument(
        "--session-id",
        type=str,
        default=None,
        help="Session id for event correlation. When omitted, read "
        "from the Stop hook stdin payload.",
    )
    parser.add_argument(
        "--quiet",
        action="store_true",
        help="Suppress the JSON summary on stdout. The audit still "
        "writes its events to the on-disk log — see --dry-run.",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Run the audit and print the summary WITHOUT writing any "
        "event. Use this for inspection: a normal run settles this "
        "turn's pending retrievals, so invoking it by hand mutates the "
        "store's usage telemetry, and a manual --session-id also "
        "defeats the settlement dedup and can re-settle retrievals a "
        "prior run already closed.",
    )
    args = parser.parse_args(argv)

    try:
        payload: dict[str, Any] = {}
        if args.transcript_path is None or args.session_id is None:
            # Bound the stdin read at byte granularity. A misbehaving
            # pipe writer streaming GB of garbage would otherwise OOM
            # the hook process before `json.loads` got a chance to
            # reject. Oversized payloads land in the same bucket as
            # malformed JSON: silent no-op, contract preserved.
            try:
                raw_payload = bounded_stream_read(
                    sys.stdin.buffer, _STDIN_PAYLOAD_CAP_BYTES
                )
            except ValueError:
                return 0
            payload = _read_payload(raw_payload.decode("utf-8", errors="replace"))

        transcript_raw = args.transcript_path or payload.get("transcript_path")
        session_id = args.session_id or payload.get("session_id")
        if not transcript_raw or not session_id:
            # Nothing to audit. Don't error — the hook fires for every
            # Stop event, and a malformed or missing payload should
            # be a silent no-op so the turn-end pipeline isn't
            # interrupted.
            return 0

        # Resolve + is_file() defense: collapses `..` segments, follows
        # symlinks to their target, and rejects fifos / devices / dirs /
        # missing files. A misconfigured Stop-hook payload (or a future
        # upstream hook that rewrites the field) can't coax the
        # transcript reader into opening `/etc/shadow` or a named pipe
        # this way. The contents go nowhere observable even without
        # this guard, but the read itself is the surface worth closing.
        transcript_path = Path(str(transcript_raw)).expanduser().resolve()
        if not transcript_path.is_file():
            return 0
        if not args.dry_run:
            _capture_checkpoint(session_id, transcript_path)
        user, assistant, model = _extract_last_exchange(transcript_path)
        if not user:
            return 0

        result = run_audit(
            user_message=user,
            assistant_response=assistant,
            session_id=str(session_id),
            client_model=model,
            dry_run=args.dry_run,
        )
        if args.dry_run:
            result = {**result, "dry_run": True}
        if not args.quiet:
            print(json.dumps(result), file=sys.stdout)
    except Exception as exc:  # noqa: BLE001 — hook must never block turn end
        print(f"bettermemory audit-turn: {exc}", file=sys.stderr)
    return 0
