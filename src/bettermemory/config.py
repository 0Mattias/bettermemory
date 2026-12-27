"""Config loading and the rules for picking a memory directory.

Resolution order for the storage directory:

1. The `BETTERMEMORY_DIR` env var, if set.
2. `./.claude-memory/` if it exists in the current working directory
   (project-scoped — write a memory while in that project, see it only
   when you come back to that project).
3. `~/.claude-memory/` (global fallback).

A user-level config file lives at `~/.config/bettermemory/config.toml` (or the
platform equivalent). It's created with defaults on first run.
"""

from __future__ import annotations

import os
import sys
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

import platformdirs

from ._fsutil import atomic_write_bytes


CONFIG_FILENAME = "config.toml"
PROJECT_DIR_NAME = ".claude-memory"
GLOBAL_DIR_NAME = ".claude-memory"
ENV_DIR_OVERRIDE = "BETTERMEMORY_DIR"

DEFAULT_CONFIG = """\
# bettermemory config
#
# See: https://github.com/0Mattias/bettermemory

[storage]
# Where memories live. Leave commented to use the default resolution rule:
#   1. $BETTERMEMORY_DIR
#   2. ./.claude-memory if cwd has one
#   3. ~/.claude-memory
# directory = "~/.claude-memory"

[behavior]
# If true, memory_write returns a "pending" result and the consumer must
# call memory_write_confirm to commit. MVP defaults to false for solo use.
require_write_confirmation = false

# Default cap on memory_search results. Clamped to 1..50 where it is read
# (the same range an explicit max_results is clamped to), not rejected
# here: a value outside the range is a harmless typo, and erroring at load
# would take the whole server down over one knob.
default_max_results = 5

# Recency boost decay. Larger = older memories get a meaningful bump.
recency_boost_half_life_days = 30

# Retrieval ranker for memory_search. One of:
#   "keyword" — the original TF + coverage + recency scorer (legacy default
#       in 1.6.0). No IDF weighting, so rare-term queries underperform.
#   "bm25"    — Okapi BM25 with the same scope-bonus + recency boost
#   "hybrid"  — reciprocal-rank-fusion of keyword + BM25. Default since
#       2.6.8; a strict improvement over either alone. Every mode is
#       deterministic code — the project ships no embedding models
#       (removed in 4.0.0). The MCP `mode` parameter on memory_search
#       overrides this per-call.
search_mode = "hybrid"

# Hybrid-mode query repairs from the retrieval campaign (5.1): listed
# discourse-filler words get a document-frequency floor in the BM25 legs
# (so corpus-rare filler like "supposed"/"remember" can't outprice real
# content terms), and when the base ranking is not confident about its
# top hit, one extra down-weighted BM25 leg over synthesized vocabulary
# (inflection variants, clipping full-forms, synonym mates — see
# src/bettermemory/expansion.py) joins the fusion. OFF BY DEFAULT: the
# lane's preregistered held-out check killed default-on (worth +15/+30
# recall@1/@5 as-asked on the technical-prose gold set; cost 1.65
# macro@5 points on conversational stores — bench/retrieval and
# bench/longmemeval carry the artifacts and the scoring). Set true if
# your store is technical prose queried casually — that is the shape
# the gains were measured on.
rescue_expansion = false

# The Lane L conversational repairs (6.1.0): when a query has a temporal
# reading ("how many weeks ago did I…", "what did I do in March?"), its
# temporal-scaffold words (day/week/ago/last/many and kin) are priced as
# common words in the BM25 legs so the question's own syntax cannot
# outprice its content, and date-anchored items matching an explicit
# window are boosted. ON BY DEFAULT: the L1 gate read measured +1.27
# LongMemEval macro-recall@5 points (+0.93 at @1) with the dev
# instrument byte-identical and no question type regressed
# (the L1 record). Queries with no temporal reading are untouched
# byte for byte. Set false to reproduce the pre-6.1.0 ranking exactly.
conversational = true

# Usage-aware ranking. When true, a bounded "endorsement" factor (the same
# shape as the recency boost — capped at +10%, so it only breaks near-ties,
# never overrides relevance) nudges memories the model has DELIBERATELY
# applied (an explicit memory_record_use(applied), not the auto-
# fallback) up the results — so a fact that keeps proving load-bearing wins
# a tie over a never-endorsed peer. Off by default: it reorders results and
# costs one event-log read per search. Counts are recent (active-log window),
# so the signal tracks current usefulness rather than lifetime popularity.
endorsement_boost = false

# The negative half of usage-aware ranking. When true, memories the model
# recently REJECTED slide down: `memory_record_use(ignored)` mildly
# (~-4% once), `contradicted` at double weight (~-7% once), both on a
# saturating curve floored at -15% — so like endorsement it can only
# break near-ties, never bury a strongly-relevant hit. A negative stops
# counting when (a) it ages out of the 30-day window, (b) a later
# NON-AUTO applied re-validates the memory, or (c) memory_update /
# memory_verify postdates it (the judged claim was fixed or re-attested).
# `corrected` never demotes — the fix already landed. Off by default: it
# reorders results and widens the per-search event read from the ~10-min
# attribution window to the full 30-day negative window (which also
# feeds `recent_negative_outcomes` annotations a complete window instead
# of a best-effort one). Enable together with endorsement_boost to close
# the usage loop in both directions.
outcome_demotion = false

# Write-time supersession. When a claim-sized memory_write carries a
# change cue (moved, switched, renamed, raised, no longer, the previous,
# ...) and diverges on a value from a stored claim about the same
# subject, the new memory gets a `supersedes` link to the stored one,
# which memory_search renders as `superseded_by` on the stale hit and
# on nothing else. The same divergence with no cue files the pair for
# memory_conflicts instead of guessing which side is current. Measured
# on bench/integrity's sealed corpus: 26 of the 40 update statements
# link to the statement they replace and nothing links a distractor,
# a hard negative or a cross-topic pair (docs/eval-results.md). Set
# false to leave links to the writer's explicit `supersedes=` list.
write_supersession = true

# Score-gated recall at prompt time. The plugin's UserPromptSubmit hook
# probes every submitted prompt with the SAME predicate the Stop hook's
# silent-miss audit uses (same pool, ranker, threshold, shields); where
# the audit would later have flagged "the model should have searched",
# the hook instead injects the top hit's id + snippet into context
# before the turn starts — a pointer, never a body, so the read path's
# verify-before-relying discipline still runs through memory_show. The
# predicate fires on ~2% of audited turns (docs/eval-results.md), which
# is what keeps generic answers unpolluted. A delivered recall is
# recorded as a `prompt_recall` event and counts as retrieval for the
# audit's shield, so it also suppresses further injections for the
# ~10-minute attribution window. Needs telemetry.enabled (off-the-books
# injections are refused). Set false to return to purely opt-in
# retrieval.
prompt_recall = true

# Deliver recall inside the caller's own project. The silent-miss audit
# deliberately declines to FLAG a turn whose top hit belongs to the git
# project the caller is standing in ("update <repo>", "push it" — no
# memory_search was owed with the source tree open). Delivery answers a
# different question: memory-resident facts (decisions, run state,
# rulings) are exactly what the source tree cannot serve, and measured
# dogfood put ~95% of replayable misses in this cohort. With this on
# (default), the prompt-recall hook also injects on those turns; the v1
# "high" bar, the retrieval shield, and the attribution-window anti-spam
# bound still apply unchanged. The audit lane is unaffected either way.
# Set false to restore the strict fires-only-where-the-audit-would-flag
# coupling.
recall_in_project = true

# Standing tier at session start. When true, the plugin's SessionStart
# hook appends the `ambient` memories the index labels local and the
# verdict reads fresh, bodies, not pointers, to the scope-counts hint it
# already prints, newest-verified first under a ~1 KB budget that
# truncates only at whole-memory boundaries, and points at the other
# ambient memories (id, scopes, provenance label, never the body) under
# the same budget. This is the one surface that delivers without being
# asked: ambient context whose trigger condition is not knowing you need
# it. Provenance and verification are the admission ticket (a body needs
# a local label and a computed-fresh staleness verdict; stale local
# ambient memories collapse to one aggregate verify-to-restore line), so
# the tier cannot ship a planted, pulled or unverified body into every
# session. Default OFF: the recall hook's default-on was
# earned by a measured ~2% firing bar, and no equivalent measurement
# exists for a tier that fires on every session open.
standing_tier = false

# Owner rules restated at the tool call. The plugin's PreToolUse hook
# (`bettermemory rule-check`) looks at a call that would write a prose
# file (.md, .txt and kin) or any file outside the current worktree. If a
# memory in scope holds a rule line about where planning or documentation
# goes (one sentence with a normative word, a subject such as "plans" or
# "documentation", and a place such as "files" or "bettermemory"), the
# call is paused once per target per session and the rule lines are shown
# to the model whole, before the write. Repeating the identical call
# lets it through. Matching is lexical; no model judges. Set false to
# turn the hook into a no-op.
rule_check = true


# Floor on `applied_count` for inclusion in `memory_health.heavily_used`.
# Default 3 — at 1 the bucket is dominated by one-off acknowledgements
# rather than repeat-use patterns. Lower it on a fresh store; raise it
# once the event log has weeks of data.
heavily_used_min_applied = 3

# Cold-endorsement ratio threshold (0.0-1.0). When > 0, the
# `cold_endorsement_memories` bucket in `memory_health` ALSO flags
# memories whose explicit-applied / total-applied ratio falls below
# this fraction — catching the "1 explicit endorsement out of 50
# auto" case the strict "explicit == 0" check misses. Default 0.0
# keeps the strict behaviour (only zero-explicit memories surface).
# Set to 0.1 to additionally surface memories where less than 10% of
# applies are explicit endorsements.
cold_endorsement_ratio_threshold = 0.0

# Days after `last_verified_at` past which a memory's verification is
# considered "stale" — the retrieval surface attaches a re-spot-check
# recommendation to the response. 30 days mirrors the recency-boost
# half-life: memories the ranker no longer treats as fresh for ordering
# also stop counting as fresh for verification. Set 0 to mark every
# verified memory stale immediately (useful in tests, rarely in practice).
verification_stale_days = 30

# Default retention for `bettermemory tombstones prune` (days). Tombstones
# are never auto-pruned; this is just the default for the CLI subcommand,
# which still requires an explicit invocation. 0 means "no default" — the
# CLI requires --older-than to be passed. Set this to e.g. 365 if you want
# `bettermemory tombstones prune` with no flag to default to one-year
# retention. Active memories are unaffected.
tombstone_retention_days = 0

# Hard cap on a single memory body's UTF-8 byte length at `memory_write`
# / `memory_update` time. Existing memories on disk are never re-validated
# — this is a write-time bound that protects against a runaway model or a
# hostile client filling disk with a multi-gigabyte body. The default of
# 1 MB is ~1000x a typical memory (which sits at 1–2 KB); raise it if you
# legitimately curate very long context dumps as single memories, lower
# it for stricter resource boundaries. Set to 0 to disable the cap.
max_content_bytes = 1000000

# Hard cap on a single episode takeaway's UTF-8 byte length at
# `episode_write` time. Separate from `max_content_bytes` because the
# takeaway lives in the YAML frontmatter region, which is itself capped
# at 64 KB (see `_frontmatter._MAX_YAML_BYTES`) — a takeaway over that
# threshold would corrupt the frontmatter, the loader would raise
# ValueError on every subsequent read, and `EpisodeStore.list_by_session`
# would silently skip the file. The episode would look committed (the
# write returned status="committed") but vanish from every read surface.
# 4 KB is generous for the documented "one-sentence summary" while
# leaving comfortable headroom inside the 64 KB YAML cap for the rest
# of the frontmatter (id, session_id, created, scopes, origin). Set to
# 0 to disable the cap.
max_takeaway_bytes = 4096

# Hard cap on the number of scopes accepted by a single memory_write,
# memory_update, or episode_write call. Defense-in-depth alongside the
# model-layer cap (also 64) — every list-shaped frontmatter field needs one.
# Roughly 2200 short scope names serialise to ~64 KB of YAML and push the
# frontmatter past `_frontmatter._MAX_YAML_BYTES`, after which the loader
# raises `ValueError` on every subsequent read and the record vanishes from
# every read surface despite the write returning status="committed". 64
# matches the verified_paths cap and is well above any realistic per-record
# scope count (1-5 in practice). Set to 0 to disable the handler-boundary
# cap (the model-layer cap still fires at 64).
max_scopes_per_write = 64

# Opt-in floor on a memory body's whitespace-separated token count at
# `memory_write` time. 0 (the default) disables it: the only shipped lower
# bound is "non-empty after stripping", so a one-word body still commits —
# which is correct for a caller storing an identifier, a path, or a version
# pin. Set it (5-8 is a reasonable band for a self-contained statement) when
# writes arrive from unattended or bulk callers, where a fragment costs a
# durable record plus the curation pass that later removes it. Enabling it
# also binds `bettermemory proposals accept` / `memory_proposals`, which
# share the write validator; `memory_update` does NOT, so a body edit can
# still take an existing memory below the floor. The default is revisited
# at 4.0.
min_content_tokens = 0

# Passive in-conversation curation surface. When the sum of dead_weight
# + drifted + cold_endorsement_memories counts (the `curation_pending`
# rollup you'd otherwise have to call `memory_scope_overview` to see)
# crosses this threshold, the FIRST successful `memory_write` of each
# session inlines a one-line `curation_hint` block on its response so
# a model that never asks for the overview still gets the nudge.
# One-shot per session — subsequent writes stay quiet. Pull-based
# discovery via `memory_health` / `memory_scope_overview` remains the
# primary path; this is a non-detour notification. Set to 0 to disable
# numerically, or set `curation_hint_enabled = false` to disable
# structurally.
curation_hint_threshold = 5
curation_hint_enabled = true

# Tool-surface breadth. Lean by default: the curation / power-user tools
# — the ones serving a deliberate curation pass rather than a
# conversational turn — are NOT registered on the MCP server, keeping the
# per-turn tool-description context lean for the common case. The set
# grows as curation-tier tools are added, so it isn't listed here:
# `docs/api.md` (in the repo linked at the top of this file) names which
# tools the gate covers and maps each to its `bettermemory` CLI
# counterpart — not all have one. Set true for the full surface — the
# curate-loop skill needs it.
# (memory_proposals also surfaces when [proposals] auto_propose is on.)
full_tool_surface = false
# Tool description length. Short by default: each tool is served with a
# few sentences on what it does, when to call it and its key arguments.
# Set true to serve the long reference descriptions (every field and
# status), which cost several thousand more tokens per turn on clients
# that load tool schemas upfront.
full_tool_descriptions = false
# Smallest tool surface. When true, only memory_search, memory_show,
# memory_write, memory_verify and memory_record_use are registered (plus
# memory_write_confirm / memory_write_cancel when require_write_confirmation
# is on). For clients that load every tool schema upfront. The episode
# tools, scope tools and memory_scope_overview are not served, so /loop
# and the curate-loop skill need this off. Overrides full_tool_surface.
core_tool_surface = false
# Show the loop and scope tools on demand. When true, episode_write,
# episode_handoff, episode_search, episode_promote, memory_scope_disable
# and memory_scope_enable stay off the tool list until the model calls
# memory_tools, which this setting adds. The client has to refetch the
# list when told it changed (Claude Code does). No effect with
# core_tool_surface, which does not serve these tools at all.
progressive_tools = false

[scopes]
# If non-empty, writes with caller-supplied scopes outside this list fail.
# Empty = anything. Two narrow exemptions, and neither is a property of
# the scopes themselves. One is ingest's: the scopes it stamps on a row
# (its provenance scope + the type tag) are exempt there — you never typed
# them, so an allowlist that doesn't name them can't silently refuse a
# whole import. And `memory_update`, whose `scopes` argument REPLACES the
# stored list: keeping a scope means resubmitting it, so the check runs
# over what an edit ADDS. A scope already on the record passes because it
# was already accepted; one that is not is still checked by name, so
# neither exemption can be borrowed to plant an unallowed scope.
allowed = []

# Singleton scopes the `fix_typo_scopes` health check must stop flagging.
# That check looks for a one-memory scope that resembles a more common one
# ("projct:foo" against "projects:foo") and recommends folding it with
# memory_rename_scope. When two projects legitimately share a name stem it
# is a FALSE POSITIVE, and it had no off switch: the recommendation
# re-fired on every curation pass, so every pass had to re-adjudicate the
# same question, and the cost of getting it wrong is asymmetric. On
# 2026-09-15 a client folded a scope this way that the memory it was
# folding forbids in bold on the owner's confirmation, after several
# earlier passes had each declined it. Its siblings (`dead_weight`,
# `cold_endorsement`) already carry suppression flags; this is that.
# Name the scope exactly as it appears; entries that are not currently
# flagged are simply inert.
typo_exceptions = []

[telemetry]
# Append-only JSONL event log at <storage>/.events.jsonl. One line per tool
# call: search queries, returned IDs, write/update/remove events. Used by the
# memory_health view, by use-recording feedback, and to tune the durability
# marker list against real traffic. Lives next to the memories — same trust
# boundary, no new permissions story. Set `enabled = false` to opt out.
enabled = true

# Rotate (gzip) the active log when it crosses this many bytes. Archives are
# kept indefinitely — prune by hand if disk pressure matters.
max_bytes = 10000000

# Search query privacy. When false (the default since 2.6.8), `memory_search`
# `query` and `memory_audit_turn` `probe_query` fields are redacted to
# `{"hash": "<sha256-prefix>", "preview": "<first 32 chars>", "len": N}`
# before landing in the event log. Correlation across events still works (a
# repeated query has the same hash) and the first ~32 characters survive for
# triage, but a secret pasted into a query no longer lives on disk verbatim.
# Set true to restore the legacy verbatim shape — useful for debugging your
# own ranker, less so for shared boxes.
log_queries_verbatim = false

[consolidate]
# Opt-in unattended consolidation — the self-improving loop. OFF by
# default. When enabled (and [telemetry] is on — the event log is both
# the debounce clock and the audit trail), the Stop hook runs the
# STRUCTURALLY-SAFE consolidation subset at turn end: conservative
# near-duplicate dedup (a reversible tombstone) and demote-never-applied
# (a non-destructive fact->ambient retag). No LLM passes, no contradiction
# resolution — nothing that needs judgement. Every action lands as a
# reviewable, reversible tombstone/event (memory_list_tombstones + the
# event log) — the deliberate opposite of invisible "Dreaming"
# consolidation. Turn this on to let the store quietly improve itself.
auto_apply = false

# Minimum hours between unattended runs. The Stop hook fires every turn;
# this debounces so the O(N^2) dedup runs at most once per window.
auto_apply_interval_hours = 24.0

# Skip the unattended pass when the active set exceeds this many memories
# — the pairwise dedup is O(N^2) and the turn-end hook must stay
# responsive. Larger stores should run `bettermemory consolidate --apply`
# by hand (or raise this once you've measured the cost on your store).
auto_apply_max_memories = 500

[proposals]
# Opt-in write-reflex closure — the capture half of the self-improving
# loop. OFF by default. When enabled, the Stop hook scans each turn's
# USER message for durable-looking statements you made but the model
# didn't save (explicit "remember…" requests, first-person
# preferences/setup facts) and queues them as INERT proposals. Nothing
# is ever written to memory automatically: review the queue with the
# `memory_proposals` tool and accept (a normal memory write) or dismiss.
# Closes the gap where durable content slips by during head-down work
# without breaking the "writes are confirmed, never silent" contract.
auto_propose = false

# Cap on the pending-proposal queue. Once it holds this many, extraction
# stops until you accept or dismiss some — bounds growth and avoids
# nagging.
max_pending = 20

[capture]
# Session capture from the Claude Code hooks. OFF by default. When
# enabled, a model distils dated memories from each session's transcript
# and writes them through the same gates as memory_write, tagged
# `session-capture` (`bettermemory capture` has the details). It runs in
# a background process, never in the hook itself, at three moments: when
# a session ends; when a session that is still open has piled up about
# `checkpoint_tokens` of conversation nobody has captured yet; and when a
# new session starts, for sessions that went quiet without ending
# cleanly (a crash, a closed laptop). Every capture is undoable with
# `bettermemory rollback --by-actor bettermemory-capture`. While it is
# on, [proposals] auto_propose stands down: both read the same messages.
# The memories are written by the model the session was talking to, on
# Claude Code's own login: there is no API key and no model to choose.
enabled = false


# Capture an open session once this much uncaptured conversation has
# built up (tokens, estimated at four characters each). The newest
# stretch is held back for the next capture, so each model call sees a
# whole segment.
checkpoint_tokens = 40000

# A session whose transcript has not changed for this long, and still
# has something uncaptured, is picked up when the next session starts.
idle_minutes = 30
"""


@dataclass
class StorageConfig:
    directory: str | None = None  # if None, use resolution rule.


@dataclass
class BehaviorConfig:
    require_write_confirmation: bool = False
    # Coerced to an int at load and NOT range-checked. Every consumer
    # narrows it through `handlers.search.clamp_search_width` instead —
    # one clamp for the request width and the audit probe's guard width,
    # so an out-of-range knob cannot move one without the other.
    default_max_results: int = 5
    recency_boost_half_life_days: float = 30.0
    # Hybrid-mode query repairs from the retrieval campaign: the
    # discourse-filler df-floor plus the coverage-gated rescue-expansion
    # leg (see `search.search`'s `rescue_expansion` parameter and
    # `expansion.py` for the committed tables). DEFAULT OFF — its own
    # preregistered held-out check killed default-on: +15/+30
    # recall@1/@5 as-asked on the technical-prose gold set
    # (bench/retrieval, 2026-08-09), −1.65 macro@5 on LongMemEval's
    # conversational stores (kill line was −0.35; the scoring lives in
    # bench/longmemeval/). True is supported and documented for stores
    # shaped like the gold set; the DEFAULT flips only via a fresh
    # preregistration on both instruments.
    rescue_expansion: bool = False
    # The Lane L conversational repairs: the temporal-scaffold df-floor
    # plus boost-only date-anchor windows (see `search.search`'s
    # `conversational` parameter; unit contract the L1 declaration,
    # gate read the L1 record). DEFAULT ON since 6.1.0 — the gate
    # measured +1.27 LongMemEval macro@5 / +0.93 @1 on the full 500 with
    # the dev instrument byte-identical, no question type regressed, and
    # the untouched holdout half generalizing stronger than the tuning
    # half. False reproduces the pre-6.1.0 ranking exactly (the repairs
    # engage only on queries with a temporal reading, so non-temporal
    # queries are byte-identical either way).
    conversational: bool = True
    # Retrieval ranker for `memory_search`. One of `keyword` (the
    # original TF + coverage + recency scorer; legacy), `bm25` (Okapi
    # BM25), or `hybrid` (RRF fusion of both; default since 2.6.8 —
    # the keyword scorer lacks IDF weighting, so rare-term queries
    # underperform, and hybrid is a strict improvement). The MCP
    # `mode` parameter on memory_search overrides this per-call.
    search_mode: str = "hybrid"
    # Usage-aware ranking. When true, a bounded endorsement factor (mirrors
    # the recency boost, capped at +10%) nudges memories the model has
    # EXPLICITLY applied up the results, so a load-bearing fact wins a
    # near-tie. Opt-in (default off): it reorders results and costs one
    # event-log read per search; see DEFAULT_CONFIG for prose.
    endorsement_boost: bool = False
    # Negative mirror of endorsement_boost: recently ignored/contradicted
    # memories slide down (bounded ≥0.85x). Opt-in — see DEFAULT_CONFIG.
    outcome_demotion: bool = False
    # Write-time supersession (`supersession.detect_supersession`): a
    # claim-sized write that carries a change cue and diverges on a value
    # from a stored claim about the same subject gets a `supersedes` link
    # to it; the same divergence without a cue files the pair for
    # memory_conflicts. Default ON — the link is annotation only (never
    # reorders a hit) and the rule set nothing false on the benchmark
    # corpus or the maintainer's store. False leaves links to the
    # writer's explicit `supersedes=` parameter.
    write_supersession: bool = True
    # Score-gated recall at prompt time (`hook.run_prompt_recall`,
    # wired to the plugin's UserPromptSubmit hook). Default ON — the
    # delivery is gated by the silent-miss predicate itself (v1 top-1
    # "high" plus its shields, ~2% of audited turns), which is the
    # don't-pollute-generic-answers stance carried by a bar instead of
    # by opt-in. Requires `telemetry.enabled` at the call site: an
    # unlogged injection is invisible to the Stop-hook shield and
    # unmeasurable, so the recall path refuses to fire rather than
    # fire off the books. See DEFAULT_CONFIG for prose.
    prompt_recall: bool = True
    # Deliver prompt recall on the project cohort (`hook.run_prompt_recall`):
    # when the caller works inside the git project the top hit was written
    # from, the silent-miss AUDIT deliberately reports "ok" (no search was
    # owed — the source tree is open), but the audit's premise does not
    # transfer to DELIVERY: memory-resident facts (decisions, run state,
    # rulings) are precisely what a source tree cannot serve, and dogfood
    # measured ~95% of replayable misses in this cohort. Default ON — the
    # v1 top-1 "high" bar, the retrieval shield, and the attribution-window
    # anti-spam bound all still gate the injection. Set false to restore
    # the strict fires-only-where-the-audit-would-flag coupling.
    recall_in_project: bool = True
    # Standing tier at session start (`cli/session_start_cmd.py`):
    # fresh-verified ambient bodies appended to the SessionStart hint
    # under a whole-memory-truncation byte budget. Default OFF at
    # introduction — unlike prompt_recall there is no measured firing
    # bar yet; see DEFAULT_CONFIG for prose.
    standing_tier: bool = False
    # Owner rules restated at the tool call (`rule_check.check`, wired
    # to the plugin's PreToolUse hook). Default ON: it reads the store
    # only for prose-file or out-of-worktree writes and pauses a call
    # once per target per session. See DEFAULT_CONFIG for prose.
    rule_check: bool = True
    # Floor on `applied_count` for inclusion in the heavily_used report.
    # Default is 3 — at 1 the bucket is mostly noise (one acknowledgement
    # is not a usage pattern). Raising it sharpens the signal at the cost
    # of seeing fewer rows when the event log is young; lowering it makes
    # the bucket more inclusive for fresh stores. Tune to taste.
    heavily_used_min_applied: int = 3
    # Cold-endorsement ratio threshold (0.0-1.0). When > 0, the
    # cold_endorsement_memories bucket also flags memories whose
    # explicit/total-applied ratio falls below this fraction, catching
    # the "1 explicit out of 50 auto" case the binary "explicit == 0"
    # check misses. Default 0.0 preserves the original strict
    # semantics (must have ZERO explicit endorsements to land in the
    # bucket). Try 0.1 to surface memories where less than 10% of
    # applies are explicit endorsements.
    cold_endorsement_ratio_threshold: float = 0.0
    # Default --older-than (days) for `bettermemory tombstones prune`.
    # 0 means "no default" — the CLI requires the flag explicitly.
    # Tombstones are never auto-pruned at runtime; this only affects
    # the human-driven CLI subcommand.
    tombstone_retention_days: int = 0
    # Days after `last_verified_at` past which the retrieval surface
    # marks a memory's verification "stale" and attaches a spot-check
    # recommendation. See `verify.compute_verification_status`. The
    # default mirrors `recency_boost_half_life_days` so freshness for
    # ranking and freshness for verification stay aligned.
    verification_stale_days: int = 30
    # Hard cap on a memory body's UTF-8 byte length at write/update time.
    # Default 1 MB — ~1000x the typical 1–2 KB memory body. 0 disables
    # the cap entirely (legacy behaviour). The check runs at the handler
    # boundary; existing on-disk memories are never re-validated, so
    # raising the cap downward doesn't reject already-stored data.
    max_content_bytes: int = 1_000_000
    # Hard cap on an episode takeaway's UTF-8 byte length at write time.
    # Separate from `max_content_bytes` because the takeaway is stored
    # in the YAML frontmatter region, which `_frontmatter` caps at
    # 64 KB to neutralise an alias-expansion DoS. A takeaway over that
    # threshold would corrupt the frontmatter, the loader would raise
    # ValueError on every subsequent read, and `list_by_session` would
    # silently skip — the episode would look committed but vanish from
    # every read surface (search, handoff, promote). Default 4 KB is
    # generous for the documented "one-sentence summary" while leaving
    # comfortable headroom inside the 64 KB YAML cap for the rest of
    # the frontmatter (id, session_id, created, scopes, origin). 0
    # disables the cap.
    max_takeaway_bytes: int = 4_096
    # Hard cap on the number of scopes accepted by a single memory_write /
    # memory_update / episode_write call. Defense-in-depth alongside the
    # model-layer cap (`models._MAX_SCOPES_PER_RECORD`, also 64) — the same
    # silent-data-loss class the takeaway cap closed in t16, applied to a
    # list-shaped frontmatter field. ~2200 short scope names serialise to
    # ~64 KB of YAML and push the frontmatter past `_frontmatter._MAX_YAML_BYTES`;
    # the loader then raises `ValueError` on every subsequent read and the
    # record vanishes from every read surface (search / list / handoff) despite
    # `status="committed"` returning. 64 matches `verified_paths` and is well
    # above the typical 1-5 scopes used in practice. Set to 0 to disable the
    # handler-boundary cap (the model-layer cap still fires).
    max_scopes_per_write: int = 64
    # Opt-in floor on a memory body's whitespace-token count at write time.
    # 0 (default, and the loader default too — this is NOT one of the
    # deliberate asymmetries) leaves the shipped "non-empty after strip"
    # bound, so a one-word body commits exactly as it always has. Enabling
    # it binds every caller of `_validate_write_payload` — memory_write and
    # accept_proposal — but not `memory_update`, which size-checks a
    # replacement body without routing through that validator. See
    # DEFAULT_CONFIG for the recommendation and the 4.0 revisit.
    min_content_tokens: int = 0
    # One-shot per-session passive curation hint. When the sum of
    # dead_weight + drifted + cold_endorsement_memories counts (the
    # `curation_pending` rollup the model would otherwise have to
    # call `memory_scope_overview` to see) exceeds this threshold,
    # the first successful `memory_write` of the session inlines a
    # one-line nudge on the response. Default 5. 0 disables the
    # nudge entirely; setting it large effectively disables. Pull-
    # based remains the primary discovery path — this just closes
    # the in-conversation surfacing loop the audit identified.
    curation_hint_threshold: int = 5
    curation_hint_enabled: bool = True
    # Tool-surface breadth. When False, the curation / power-user MCP tools
    # are NOT registered, keeping their (long) descriptions out of the context
    # every client pays on every turn. `builder._register_tools` holds the gate
    # and states the membership rule that decides what belongs in it;
    # `tests/test_tool_surface.py::_GATED` pins the set; docs/api.md maps each
    # gated tool to its `bettermemory` CLI counterpart, and names the ones that
    # have none. memory_proposals also auto-registers whenever [proposals]
    # auto_propose is on.
    #
    # Deliberate default asymmetry (see `load_config` and the round-trip test
    # in tests/test_config.py): this dataclass default is True, so an
    # explicitly-constructed Config — tests, programmatic embedders importing
    # bettermemory — gets the full capability set. The SHIPPED default that
    # `load_config()` applies when the user has no config.toml is False (lean).
    # Leanness is a deployment policy for the typical MCP client, not a
    # property of the config object; the loader is the policy layer (and these
    # objects are frozen, so policy can't be applied post-construction). The
    # curate-loop skill drives memory_health / memory_acknowledge_miss /
    # memory_restore as MCP tools, so it needs full_tool_surface = true.
    #
    # The ORIGINAL cut was measured in the dogfood event log: 43% of sessions
    # never called any memory tool, and the six tools gated at that time —
    # memory_health, memory_acknowledge_miss, memory_rename_scope,
    # memory_restore, memory_list_tombstones, memory_proposals — had 0-8
    # organic calls each across 190 sessions. That census is a historical
    # record of why the gate exists, NOT the current gated set: tools gated
    # since qualify under the membership rule instead, and the measurement
    # predates them.
    #
    # This knob stays a BOOL: a third "core" tier below the lean surface was
    # evaluated 2026-07-31 and closed. Priced per tool against what the
    # shipped guidance actually instructs, every candidate is spoken for —
    # memory_show is the rebase step both stale hints hand back,
    # memory_remove is the only action memory_health's two largest
    # recommendations offer and the one tool with no CLI counterpart to
    # fall back on, memory_scope_disable is instructed verbatim by the
    # system-prompt addendum and the plugin skill (memory_scope_enable is
    # its undo), and memory_list is in that addendum's tool headline and in
    # DESC_MEMORY_AUDIT_TURN's retrieval-event set. So the flow-complete
    # core is the lean surface itself and saves zero; dropping all five
    # regardless is 9% of the resident tool surface. A schema-deferring
    # client already pays under 1% by fetching schemas on demand, which is
    # why the server instructions name the four tools to load first rather
    # than offering a preset. The per-tool figures are re-derived on
    # every run by tests/test_resident_footprint.py, which is where the
    # full measurement lives.
    full_tool_surface: bool = True
    # Same asymmetry as `full_tool_surface`: the dataclass default serves
    # the long reference descriptions, so an explicitly-constructed Config
    # (tests, embedders) is unchanged; `load_config()` ships the short ones
    # (handlers/short_descriptions.py) unless the user sets this true.
    full_tool_descriptions: bool = True
    # Opt-in five-tool surface; see DEFAULT_CONFIG and builder.CORE_TOOLS.
    core_tool_surface: bool = False
    # Hide the loop and scope tools until asked; see DEFAULT_CONFIG and
    # tool_groups.py.
    progressive_tools: bool = False


@dataclass
class ScopesConfig:
    allowed: list[str] = field(default_factory=list)
    # Singleton scopes that `memory_health`'s `fix_typo_scopes` check must
    # stop flagging. See DEFAULT_CONFIG for why this exists.
    typo_exceptions: list[str] = field(default_factory=list)


@dataclass
class TelemetryConfig:
    """Event-log toggles. See DEFAULT_CONFIG for prose."""

    enabled: bool = True
    max_bytes: int = 10_000_000
    # When false (the default since 2.6.8), `memory_search` query text and
    # `memory_audit_turn` `probe_query` are redacted in the event log —
    # replaced with `{"hash": "<sha256-prefix>", "preview": "<32 chars>",
    # "len": <int>}`. Correlation across events still works (same query
    # has the same hash), and the first ~32 characters survive for triage,
    # but a secret pasted into a search no longer lands on disk verbatim.
    # Set true to restore the legacy verbatim shape. The event-log file is
    # also chmod'd 0o600 on first write, so this is defense-in-depth rather
    # than a permissions story.
    log_queries_verbatim: bool = False


@dataclass
class ConsolidateConfig:
    """Opt-in unattended consolidation. See DEFAULT_CONFIG for prose.

    Default OFF. When `auto_apply` is true AND telemetry is enabled (the
    event log is both the debounce clock and the audit trail), the Stop
    hook runs the *structurally-safe* consolidation subset — conservative
    near-duplicate dedup (reversible tombstone) and demote-never-applied
    (non-destructive fact→ambient retag) — at most once per
    `auto_apply_interval_hours`, and only when the active set is at or
    below `auto_apply_max_memories` (the pairwise dedup is O(N²); the cap
    keeps the turn-end hook responsive). Every action lands as a
    reviewable, reversible tombstone/event — the deliberate opposite of
    invisible "Dreaming" consolidation.
    """

    auto_apply: bool = False
    auto_apply_interval_hours: float = 24.0
    auto_apply_max_memories: int = 500


@dataclass
class ProposalsConfig:
    """Opt-in write-reflex closure. See DEFAULT_CONFIG for prose.

    Default OFF. When `auto_propose` is true, the Stop hook scans each
    turn's user message for durable-looking statements the model didn't
    write and queues them — inert and review-gated — for the
    `memory_proposals` tool. `max_pending` caps the queue so it can't
    grow without bound or nag: once full, extraction stops until
    proposals are accepted or dismissed.
    """

    auto_propose: bool = False
    max_pending: int = 20


@dataclass
class CaptureConfig:
    """Session capture from the Claude Code hooks. See DEFAULT_CONFIG for
    prose; `capture_hook` reads it.

    Default OFF. There is no model setting: capture uses the model the
    captured session was talking to (`capture.resolve_model`). `checkpoint_tokens`
    is the uncaptured backlog that triggers a capture of an open session,
    and `idle_minutes` how long a transcript must sit unchanged before a
    new session's start picks it up.
    """

    enabled: bool = False
    checkpoint_tokens: int = 40_000
    idle_minutes: int = 30


@dataclass
class Config:
    storage: StorageConfig = field(default_factory=StorageConfig)
    behavior: BehaviorConfig = field(default_factory=BehaviorConfig)
    scopes: ScopesConfig = field(default_factory=ScopesConfig)
    telemetry: TelemetryConfig = field(default_factory=TelemetryConfig)
    consolidate: ConsolidateConfig = field(default_factory=ConsolidateConfig)
    proposals: ProposalsConfig = field(default_factory=ProposalsConfig)
    capture: CaptureConfig = field(default_factory=CaptureConfig)
    config_path: Path | None = None

    # ---- methods ----------------------------------------------------------

    def resolved_directory(self, cwd: Path | None = None) -> Path:
        """Apply the resolution rule and return an absolute directory path."""
        env_override = os.environ.get(ENV_DIR_OVERRIDE)
        if env_override:
            resolved = Path(env_override).expanduser().resolve()
            _warn_on_system_dir(ENV_DIR_OVERRIDE, resolved)
            return resolved

        if self.storage.directory:
            resolved = Path(self.storage.directory).expanduser().resolve()
            _warn_on_system_dir("[storage] directory", resolved)
            return resolved

        # `Path.cwd()` raises FileNotFoundError when the process's working
        # directory has been deleted out from under it — a real failure mode
        # in the Stop hook, where the user can `rm -rf` the dir they were
        # working in before the turn ends. Skip the project-scoped branch
        # and fall through to the global default in that case rather than
        # letting the exception escape and surface as a hook error banner.
        resolved_cwd: Path | None
        if cwd is not None:
            resolved_cwd = cwd.resolve()
        else:
            try:
                resolved_cwd = Path.cwd().resolve()
            except (FileNotFoundError, OSError):
                resolved_cwd = None

        if resolved_cwd is not None:
            project_dir = resolved_cwd / PROJECT_DIR_NAME
            # `os.path.isdir` rather than `Path.is_dir()`: the latter
            # re-raises EACCES and friends on 3.11-3.13 (and answers
            # False on 3.14), so a cwd whose children cannot be stat'd
            # aborted every entry path — CLI, server startup, both
            # hooks — instead of taking the global fallback the
            # unreadable-cwd branch above already takes. "Could not
            # stat the project store" and "there is no project store"
            # both mean the store this process can use lives elsewhere.
            if os.path.isdir(project_dir) and _is_project_store(project_dir):
                return project_dir.resolve()

        return (Path.home() / GLOBAL_DIR_NAME).resolve()


def _is_project_store(project_dir: Path) -> bool:
    """Whether a project's `.claude-memory` is the store there: any folder,
    or a link that leads to a store.

    A repository can carry a link of that name to any folder of the user's.
    Taken as a store, that folder would get this project's files and lose
    the rights of other users on it, so the next place is used instead."""
    if not os.path.islink(project_dir):
        return True
    from .store import holds_a_store

    if holds_a_store(project_dir):
        return True
    import logging

    logging.getLogger("bettermemory.config").warning(
        "%s is a link to a folder that holds no memories, so it is not used. "
        "If you made it to start a store there, run this once: "
        "BETTERMEMORY_DIR=%s bettermemory reindex",
        project_dir,
        os.path.realpath(project_dir),
    )
    return False


# Path prefixes that almost certainly indicate a misconfigured env var
# (someone typed `BETTERMEMORY_DIR=/etc` thinking it was relative, or
# the var got expanded against the wrong base). The store would then
# try to `mkdir(parents=True, exist_ok=True)` under a system directory
# and either EPERM at startup or — worse, if run as root — succeed and
# scatter markdown files into `/etc`. The warning is informational
# only; we still honour the value because there are legitimate cases
# (a custom mount, a chroot, an ops-managed prefix) we can't predict.
# `/var` is intentionally NOT in this list: macOS routes its per-user
# tmp dir through `/var/folders/...` (which resolves to `/private/var/...`),
# so warning on `/var` would fire on every legitimate `tmp_path` test
# and every ad-hoc tmpdir use. The protected set focuses on directories
# a user definitely doesn't mean to use as a writable memory store.
_SYSTEM_DIR_PREFIXES: tuple[Path, ...] = (
    Path("/etc"),
    Path("/usr"),
    Path("/bin"),
    Path("/sbin"),
    Path("/boot"),
    Path("/dev"),
    Path("/proc"),
    Path("/sys"),
)


def _warn_on_system_dir(source: str, resolved: Path) -> None:
    import logging

    for raw_prefix in _SYSTEM_DIR_PREFIXES:
        # `.resolve()` normalises macOS symlinks (`/etc` -> `/private/etc`,
        # `/var` -> `/private/var`). Without this, a `BETTERMEMORY_DIR=/etc/...`
        # that resolves to `/private/etc/...` on macOS would slip past
        # the is_relative_to check. Linux is already canonical so the
        # call is a no-op there. Tolerate non-existent prefixes silently
        # — different platforms have different system dirs.
        try:
            prefix = raw_prefix.resolve()
        except (OSError, ValueError):
            prefix = raw_prefix
        try:
            if resolved == prefix or resolved.is_relative_to(prefix):
                logging.getLogger("bettermemory.config").warning(
                    "%s resolves to %s, which is under a system directory "
                    "(%s). bettermemory will still try to use it, but this "
                    "is almost always a misconfiguration — check your env "
                    "var or config and point at a user-writable path.",
                    source,
                    resolved,
                    raw_prefix,
                )
                return
        except ValueError:
            # Path.is_relative_to raises on Windows when comparing
            # across drives; tolerate that silently.
            continue


# ---------------------------------------------------------------------------
# Loading
# ---------------------------------------------------------------------------


# Strings that a string-typed TOML value can take to mean True / False.
# TOML's own `bool` type round-trips fine, but a value the user *quoted*
# (`x = "false"`) arrives as the str "false", and `bool("false")` is True
# — so a naive `bool(raw.get(...))` silently flips a quoted privacy opt-out
# ON. These sets map the common textual spellings; anything else falls back
# to the caller-supplied default rather than to truthiness.
_TRUE_STRINGS = frozenset({"true", "1", "yes", "on"})
_FALSE_STRINGS = frozenset({"false", "0", "no", "off", ""})


def _coerce_bool(value: object, default: bool) -> bool:
    """Coerce a TOML-sourced value to bool without the str trap.

    - A real ``bool`` passes through unchanged.
    - A ``str`` is matched case-insensitively after trimming against the
      true/false spellings above ("true"/"1"/"yes"/"on" -> True;
      "false"/"0"/"no"/"off"/"" -> False). An UNRECOGNISED string falls
      back to ``default`` — never to ``bool(non_empty_str) == True``,
      which is the bug this helper exists to prevent (a quoted
      ``log_queries_verbatim = "false"`` must stay False).
    - Anything else (int, None, list, ...) falls back to ``default``.
    """
    if isinstance(value, bool):
        return value
    if isinstance(value, str):
        token = value.strip().lower()
        if token in _TRUE_STRINGS:
            return True
        if token in _FALSE_STRINGS:
            return False
        return default
    return default


def _coerce_positive_int(value: object, default: int) -> int:
    """Coerce to ``int`` and clamp a non-positive result to ``default``.

    A 0 or negative byte cap would otherwise reach the rotation guard in
    ``events._rotate_if_needed`` and make ``size < max_bytes`` never hold,
    triggering a gzip rotation on every append (a rotation storm). Treat
    ``<= 0`` as "use the default" at load time; ``events`` separately
    treats ``<= 0`` as "never rotate" for an explicitly-constructed
    Recorder. A non-int / unparseable value also falls back to ``default``.
    """
    # Narrow before calling int() so mypy strict (no int(object) overload) and
    # warn_return_any stay happy. bool is an int subclass — accept it directly.
    coerced: int
    if isinstance(value, bool):
        coerced = int(value)
    elif isinstance(value, int):
        coerced = value
    elif isinstance(value, str):
        try:
            coerced = int(value)
        except ValueError:
            return default
    else:
        return default
    if coerced <= 0:
        return default
    return coerced


def _malformed_config_msg(
    label: str, value: object, config_path: Path | None, expected: str
) -> str:
    """Clear, located error for a mistyped config value — names the
    section/key, the offending value, and the file, so a bad TOML entry
    fails with ``malformed config in <path>: [section] key = '…' must be
    <expected>`` instead of an opaque stdlib ``int()``/``float()``
    traceback escaping ``load_config`` (which crashes ``bettermemory
    serve`` startup with no hint at the culprit key)."""
    where = f" in {config_path}" if config_path is not None else ""
    return f"malformed config{where}: {label} = {value!r} must be {expected}"


def _coerce_int(
    value: object, default: int, *, label: str, config_path: Path | None
) -> int:
    """Coerce a TOML value to ``int``, raising a located ValueError on a
    non-numeric value rather than letting a bare ``int(...)`` escape
    ``load_config``. Valid-input behaviour is identical to the prior bare
    ``int(...)``: a real int (or bool, an int subclass) passes through; a
    numeric string parses; a float truncates. ``None`` (key absent) yields
    ``default``."""
    if value is None:
        return default
    if isinstance(value, bool):
        return int(value)
    if isinstance(value, int):
        return value
    if isinstance(value, float):
        return int(value)
    if isinstance(value, str):
        try:
            return int(value.strip())
        except ValueError as exc:
            raise ValueError(
                _malformed_config_msg(label, value, config_path, "an integer")
            ) from exc
    raise ValueError(_malformed_config_msg(label, value, config_path, "an integer"))


#: The four modes `search.search` dispatches on. Duplicated from the
#: `SearchMode` Literal rather than imported because `config` is imported
#: by `search`, not the other way round; `test_config.py` cross-pins the
#: two so the copy cannot drift.
_SEARCH_MODES = ("keyword", "bm25", "hybrid")


def _coerce_search_mode(value: object, *, config_path: Path | None) -> str:
    """Normalise `[behavior] search_mode`, falling back to `hybrid`.

    Unlike the scalars above this does NOT raise, and unlike the old bare
    `str(...)` it does not pass the value through untouched. Both of those
    were wrong for this knob, because its consumers each made a different
    assumption about what it holds: `handlers.search.memory_search` passed
    `search_mode or "hybrid"` through unnormalised, `search.search` raises
    on anything outside the three literals, and the since-removed web UI
    silently ranked with its own hybrid fallback. Historically a config
    saying `search_mode = "Semantic"` loaded an embedding model, made
    EVERY `memory_search` call raise, and served a working lexical web
    page — three behaviours from one string. Normalising here makes every
    consumer agree. Falling back rather
    than raising follows `default_max_results`' rule that a bad value in
    one knob must not take the server down — and the fallback is loud.
    The legacy pre-4.0 value `"semantic"` lands here too: the lane was
    removed outright, so the warning below is that config's one
    migration notice.

    Scope, stated so it is not mistaken for a whole-system invariant:
    this runs in `load_config`, so it covers config FILES. A programmatic
    embedder building `BehaviorConfig(search_mode=...)` directly still
    reaches the consumers unnormalised. That is deliberate and matches
    how `full_tool_surface` already works — these are value types and
    the loader is the policy layer — and it is why
    downstream consumers keep their own guards rather than trusting
    every constructor path was normalised.
    """
    if value is None:
        return "hybrid"
    normalised = str(value).strip().lower()
    if normalised in _SEARCH_MODES:
        return normalised
    import logging

    logging.getLogger("bettermemory.config").warning(
        "[behavior] search_mode = %r is not one of %s%s; falling back to "
        "'hybrid' (keyword + BM25 fused). The pre-4.0 'semantic' mode was "
        "removed with the embedding lane — delete the line to silence "
        "this; nothing else will report it.",
        value,
        ", ".join(_SEARCH_MODES),
        f" (in {config_path})" if config_path is not None else "",
    )
    return "hybrid"


def _coerce_float(
    value: object, default: float, *, label: str, config_path: Path | None
) -> float:
    """Coerce a TOML value to ``float``, raising a located ValueError on a
    non-numeric value (cf. ``_coerce_int``). Valid-input behaviour matches
    the prior bare ``float(...)``."""
    if value is None:
        return default
    if isinstance(value, bool):
        return float(value)
    if isinstance(value, (int, float)):
        return float(value)
    if isinstance(value, str):
        try:
            return float(value.strip())
        except ValueError as exc:
            raise ValueError(
                _malformed_config_msg(label, value, config_path, "a number")
            ) from exc
    raise ValueError(_malformed_config_msg(label, value, config_path, "a number"))


def _coerce_str_list(
    value: object, *, label: str, config_path: Path | None
) -> list[str]:
    """Coerce a TOML list-of-strings, REJECTING a bare string scalar.

    ``list("myproject")`` silently char-explodes to ``['m', 'y', ...]`` —
    a forgotten-brackets ``allowed = "myproject"`` would then build a
    per-character allowlist that rejects every real write while accepting
    single-character scopes. Reject a non-list (and any non-string entry)
    with a clear, located error instead of the silent explosion."""
    if value is None:
        return []
    if not isinstance(value, (list, tuple)):
        raise ValueError(
            _malformed_config_msg(label, value, config_path, "a list of strings")
            + " — did you forget the [ ] brackets?"
        )
    out: list[str] = []
    for item in value:
        if not isinstance(item, str):
            raise ValueError(
                _malformed_config_msg(label, item, config_path, "a string (in a list)")
            )
        out.append(item)
    return out


def _coerce_optional_str(
    value: object, *, label: str, config_path: Path | None
) -> str | None:
    """Require a TOML value to be a string when present (cf. ``_coerce_int``).

    ``[storage] directory`` was the one config key with no type check: a
    mistyped ``directory = 123`` (or ``true``, or ``["/a"]``) loaded
    cleanly and first failed deep inside ``Config.resolved_directory()``
    at ``Path(self.storage.directory)`` with a bare stdlib TypeError
    naming neither the key nor the file — crashing ``bettermemory serve``
    startup, and silently no-opping the Stop-hook audit lane (whose broad
    except swallows the traceback and exits 0). Reject non-strings at
    load time with the same located ``_malformed_config_msg`` error every
    other scalar key gets. ``None`` (key absent) passes through so the
    resolution rule in ``resolved_directory`` still fires. No coercion of
    other types to str: a quoted path is the only valid spelling."""
    if value is None or isinstance(value, str):
        return value
    raise ValueError(_malformed_config_msg(label, value, config_path, "a string path"))


def default_config_path() -> Path:
    return Path(platformdirs.user_config_dir("bettermemory")) / CONFIG_FILENAME


# T9: 3.2.0 renamed `endorsement_debt_ratio_threshold` ->
# `cold_endorsement_ratio_threshold` (commit 7346ecc) with no alias, so a
# user upgrading from 3.1.x with the old key in their TOML silently lost
# the threshold (fell back to the 0.0 default). This shim accepts the
# old key, maps it to the new field, and emits a one-shot per-(path,key)
# deprecation warning. Once-per-process matches the divergence-warning
# guard in store.py: a long-lived server (`bettermemory serve`) that
# rereads config on signal shouldn't spam the log on every reload, but
# two distinct config paths in the same process each get their own
# warning. Drop this shim no earlier than 3.4.x — long enough that any
# 3.1.x user has seen the deprecation warning at least once. The
# removed-key notice below shares the set, keyed `<key>+removed`.
_DEPRECATED_KEY_WARNED_PATHS: set[tuple[Path, str]] = set()


# [behavior] keys a major release removed after a deprecation cycle:
# key -> (the release that removed it, why). A config written for the
# earlier line can still carry the line, and the upgrade must not turn
# that into a failed load — the same rule `_coerce_search_mode` applies
# to a stale `search_mode = "semantic"`. The key is ignored and the
# operator is told once, since nothing else will ever report it.
_REMOVED_BEHAVIOR_KEYS: dict[str, tuple[str, str]] = {
    "corroboration_boost": (
        "8.0.0",
        "the ranking nudge it enabled read the `corroborations` rollup, "
        "which only bumps when a memory_write is dedup-rejected — a bar "
        "prose-sized memories do not reach, so the flag never changed a "
        "ranking (deprecated in 7.6.0). The rollup itself stays and "
        "still keeps corroborated memories out of dead-weight curation",
    ),
}


def _drop_removed_behavior_keys(
    behavior_raw: dict[str, object], config_path: Path
) -> None:
    """Drop every removed `[behavior]` key, warning once per (config, key).

    Whatever value the line holds is discarded unread, so no spelling
    of it (`true`, `false`, a quoted string) can fail the load: the
    setting it named no longer exists to receive one. Removed keys use
    the log lane, like the deprecation notices that preceded them — the
    operator who set the line reads server logs, not Python's warnings
    channel — with the same one-shot `(resolved path, key)` guard as
    `_apply_legacy_endorsement_debt_alias`, so a long-lived server that
    rereads config on signal does not repeat itself.
    """
    present = [k for k in _REMOVED_BEHAVIOR_KEYS if k in behavior_raw]
    if not present:
        return

    try:
        resolved = config_path.resolve()
    except OSError:
        resolved = config_path

    import logging

    log = logging.getLogger("bettermemory.config")
    for key in present:
        # Popped, as the legacy alias pops its stale key, so the dict the
        # loader reads below holds only settings that still exist.
        behavior_raw.pop(key)
        removed_in, why = _REMOVED_BEHAVIOR_KEYS[key]
        guard_key = (resolved, f"{key}+removed")
        if guard_key in _DEPRECATED_KEY_WARNED_PATHS:
            continue
        _DEPRECATED_KEY_WARNED_PATHS.add(guard_key)
        log.warning(
            "bettermemory: TOML config at %s sets [behavior] `%s`, which "
            "was removed in bettermemory %s — %s. The line is ignored; "
            "delete it to silence this warning.",
            resolved,
            key,
            removed_in,
            why,
        )


def _apply_legacy_endorsement_debt_alias(
    behavior_raw: dict[str, object], config_path: Path
) -> None:
    """Translate the pre-3.2 `endorsement_debt_ratio_threshold` key to
    its 3.2 successor `cold_endorsement_ratio_threshold` in place.

    Four cases:

    1. Only the old key present -> copy the value under the new key and
       emit a one-shot DEPRECATION warning pointing at both names.
    2. Only the new key present -> no-op.
    3. Both present -> the new key wins (last writer wins on intent;
       the user clearly added it explicitly). Emit a STRONGER one-shot
       warning telling them to delete the stale old key.
    4. Neither present -> no-op.

    The (config_path, key) key on the warned-set lets a process serving
    multiple memory directories surface each config's drift separately,
    matching the `_DIVERGENCE_WARNED_ROOTS` discipline in store.py.
    Best-effort key resolution: `config_path.resolve()` collapses
    symlinks so two `load_config` calls naming the same file via
    different paths share one warning.
    """
    old_key = "endorsement_debt_ratio_threshold"
    new_key = "cold_endorsement_ratio_threshold"
    if old_key not in behavior_raw:
        return

    try:
        resolved = config_path.resolve()
    except OSError:
        # If the path can't be resolved (deleted out from under us between
        # the `open()` and here), fall back to the unresolved path so the
        # one-shot guard still works for the common case.
        resolved = config_path

    import logging

    log = logging.getLogger("bettermemory.config")

    if new_key in behavior_raw:
        # Both keys present: the new one wins. Stronger nudge — the user
        # is carrying dead config that's silently doing nothing.
        guard_key = (resolved, f"{old_key}+both")
        if guard_key not in _DEPRECATED_KEY_WARNED_PATHS:
            _DEPRECATED_KEY_WARNED_PATHS.add(guard_key)
            log.warning(
                "bettermemory: TOML config at %s sets BOTH the legacy "
                "`%s` and its 3.2.0 replacement `%s` under [behavior]. "
                "The new key wins; the legacy key is being ignored. "
                "Delete `%s` from your TOML to silence this warning.",
                resolved,
                old_key,
                new_key,
                old_key,
            )
        # Drop the legacy key so downstream code sees a clean dict.
        behavior_raw.pop(old_key, None)
        return

    # Old key only: migrate the value and warn once.
    behavior_raw[new_key] = behavior_raw.pop(old_key)
    guard_key = (resolved, old_key)
    if guard_key not in _DEPRECATED_KEY_WARNED_PATHS:
        _DEPRECATED_KEY_WARNED_PATHS.add(guard_key)
        log.warning(
            "bettermemory: TOML config at %s uses the deprecated "
            "`%s` key under [behavior]. The key was renamed to `%s` "
            "in 3.2.0; the legacy name still works for now but will "
            "be dropped in a future release. Rename "
            "`%s` to `%s` in your TOML to silence this warning.",
            resolved,
            old_key,
            new_key,
            old_key,
            new_key,
        )


def load_config(path: Path | None = None) -> Config:
    """Load config from `path`, creating it with defaults if missing."""
    config_path = path or default_config_path()
    config_path.parent.mkdir(parents=True, exist_ok=True)
    if not config_path.exists():
        # Atomic + durable write via `_fsutil.atomic_write_bytes`: a plain
        # `config_path.write_text(...)` here would leave a truncated TOML
        # on power loss / process kill mid-write, and the next run would
        # see a malformed config and crash at `tomllib.load`. The helper
        # writes to a tmp sibling, fsyncs, atomic-renames into place, and
        # fsyncs the parent directory.
        atomic_write_bytes(config_path, DEFAULT_CONFIG.encode("utf-8"))
        # First-run notice on stderr so consumers see what happened.
        print(
            f"[bettermemory] created default config at {config_path}",
            file=sys.stderr,
        )

    with config_path.open("rb") as f:
        data = tomllib.load(f)

    storage_raw = data.get("storage", {})
    behavior_raw = data.get("behavior", {})
    scopes_raw = data.get("scopes", {})
    telemetry_raw = data.get("telemetry", {})
    consolidate_raw = data.get("consolidate", {})
    proposals_raw = data.get("proposals", {})
    capture_raw = data.get("capture", {})

    # T9: back-compat for the 3.1.x -> 3.2.0 TOML key rename. Mutates
    # `behavior_raw` so the downstream `behavior_raw.get(...)` lookups
    # below pick up the legacy value under the new key.
    _apply_legacy_endorsement_debt_alias(behavior_raw, config_path)

    # Keys a major removed: ignored with a one-time notice, so a config
    # written for the previous line still loads.
    _drop_removed_behavior_keys(behavior_raw, config_path)

    return Config(
        storage=StorageConfig(
            directory=_coerce_optional_str(
                storage_raw.get("directory"),
                label="[storage] directory",
                config_path=config_path,
            )
        ),
        behavior=BehaviorConfig(
            require_write_confirmation=_coerce_bool(
                behavior_raw.get("require_write_confirmation"), False
            ),
            default_max_results=_coerce_int(
                behavior_raw.get("default_max_results"),
                5,
                label="[behavior] default_max_results",
                config_path=config_path,
            ),
            search_mode=_coerce_search_mode(
                behavior_raw.get("search_mode"), config_path=config_path
            ),
            rescue_expansion=_coerce_bool(behavior_raw.get("rescue_expansion"), False),
            conversational=_coerce_bool(behavior_raw.get("conversational"), True),
            recency_boost_half_life_days=_coerce_float(
                behavior_raw.get("recency_boost_half_life_days"),
                30.0,
                label="[behavior] recency_boost_half_life_days",
                config_path=config_path,
            ),
            endorsement_boost=_coerce_bool(
                behavior_raw.get("endorsement_boost"), False
            ),
            outcome_demotion=_coerce_bool(behavior_raw.get("outcome_demotion"), False),
            write_supersession=_coerce_bool(
                behavior_raw.get("write_supersession"), True
            ),
            prompt_recall=_coerce_bool(behavior_raw.get("prompt_recall"), True),
            recall_in_project=_coerce_bool(behavior_raw.get("recall_in_project"), True),
            standing_tier=_coerce_bool(behavior_raw.get("standing_tier"), False),
            rule_check=_coerce_bool(behavior_raw.get("rule_check"), True),
            heavily_used_min_applied=_coerce_int(
                behavior_raw.get("heavily_used_min_applied"),
                3,
                label="[behavior] heavily_used_min_applied",
                config_path=config_path,
            ),
            cold_endorsement_ratio_threshold=_coerce_float(
                behavior_raw.get("cold_endorsement_ratio_threshold"),
                0.0,
                label="[behavior] cold_endorsement_ratio_threshold",
                config_path=config_path,
            ),
            tombstone_retention_days=_coerce_int(
                behavior_raw.get("tombstone_retention_days"),
                0,
                label="[behavior] tombstone_retention_days",
                config_path=config_path,
            ),
            verification_stale_days=_coerce_int(
                behavior_raw.get("verification_stale_days"),
                30,
                label="[behavior] verification_stale_days",
                config_path=config_path,
            ),
            max_content_bytes=_coerce_int(
                behavior_raw.get("max_content_bytes"),
                1_000_000,
                label="[behavior] max_content_bytes",
                config_path=config_path,
            ),
            max_takeaway_bytes=_coerce_int(
                behavior_raw.get("max_takeaway_bytes"),
                4_096,
                label="[behavior] max_takeaway_bytes",
                config_path=config_path,
            ),
            max_scopes_per_write=_coerce_int(
                behavior_raw.get("max_scopes_per_write"),
                64,
                label="[behavior] max_scopes_per_write",
                config_path=config_path,
            ),
            min_content_tokens=_coerce_int(
                behavior_raw.get("min_content_tokens"),
                0,
                label="[behavior] min_content_tokens",
                config_path=config_path,
            ),
            curation_hint_threshold=_coerce_int(
                behavior_raw.get("curation_hint_threshold"),
                5,
                label="[behavior] curation_hint_threshold",
                config_path=config_path,
            ),
            curation_hint_enabled=_coerce_bool(
                behavior_raw.get("curation_hint_enabled"), True
            ),
            # Shipped default is LEAN: when the user hasn't set this key, the
            # server hides the curation/power-user tools. This intentionally
            # diverges from the BehaviorConfig dataclass default (True) — the
            # loader is the deployment-policy layer. See that field's comment
            # and the round-trip test's documented exception. Set
            # `full_tool_surface = true` under [behavior] for the full surface.
            full_tool_surface=_coerce_bool(
                behavior_raw.get("full_tool_surface"), False
            ),
            # Shipped default is SHORT descriptions; see BehaviorConfig.
            full_tool_descriptions=_coerce_bool(
                behavior_raw.get("full_tool_descriptions"), False
            ),
            core_tool_surface=_coerce_bool(
                behavior_raw.get("core_tool_surface"), False
            ),
            progressive_tools=_coerce_bool(
                behavior_raw.get("progressive_tools"), False
            ),
        ),
        scopes=ScopesConfig(
            allowed=_coerce_str_list(
                scopes_raw.get("allowed"),
                label="[scopes] allowed",
                config_path=config_path,
            ),
            typo_exceptions=_coerce_str_list(
                scopes_raw.get("typo_exceptions"),
                label="[scopes] typo_exceptions",
                config_path=config_path,
            ),
        ),
        telemetry=TelemetryConfig(
            enabled=_coerce_bool(telemetry_raw.get("enabled"), True),
            # Clamp a 0/negative configured cap to the default — a non-positive
            # value reaching events._rotate_if_needed makes the size guard never
            # hold and gzip-rotates on every append (rotation storm).
            max_bytes=_coerce_positive_int(telemetry_raw.get("max_bytes"), 10_000_000),
            log_queries_verbatim=_coerce_bool(
                telemetry_raw.get("log_queries_verbatim"), False
            ),
        ),
        consolidate=ConsolidateConfig(
            auto_apply=_coerce_bool(consolidate_raw.get("auto_apply"), False),
            auto_apply_interval_hours=_coerce_float(
                consolidate_raw.get("auto_apply_interval_hours"),
                24.0,
                label="[consolidate] auto_apply_interval_hours",
                config_path=config_path,
            ),
            auto_apply_max_memories=_coerce_int(
                consolidate_raw.get("auto_apply_max_memories"),
                500,
                label="[consolidate] auto_apply_max_memories",
                config_path=config_path,
            ),
        ),
        proposals=ProposalsConfig(
            auto_propose=_coerce_bool(proposals_raw.get("auto_propose"), False),
            max_pending=_coerce_int(
                proposals_raw.get("max_pending"),
                20,
                label="[proposals] max_pending",
                config_path=config_path,
            ),
        ),
        capture=_load_capture(capture_raw, config_path),
        config_path=config_path,
    )


def _load_capture(raw: dict[str, object], config_path: Path | None) -> CaptureConfig:
    return CaptureConfig(
        enabled=_coerce_bool(raw.get("enabled"), False),
        checkpoint_tokens=max(
            _coerce_int(
                raw.get("checkpoint_tokens"),
                40_000,
                label="[capture] checkpoint_tokens",
                config_path=config_path,
            ),
            1,
        ),
        idle_minutes=max(
            _coerce_int(
                raw.get("idle_minutes"),
                30,
                label="[capture] idle_minutes",
                config_path=config_path,
            ),
            0,
        ),
    )
