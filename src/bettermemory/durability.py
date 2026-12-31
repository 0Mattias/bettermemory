"""Structural durability check for memory_write.

The transient-marker rule used to live in `prompts.py` and the tool
description — it relied on the model spotting "currently", "today I", etc.
in a body it was about to write, and aborting on its own. That's
aspirational, not enforced; under task focus the reflective step gets
skipped and a transient body slips through.

This module moves the rule into code:

- `TRANSIENT_PHRASE_MARKERS` is the canonical list. The system prompt
  references the principle but doesn't enumerate phrases; the tool tells
  the caller which marker fired.
- `find_transient_markers(body)` returns the hits, or empty if the body
  is durable. Word-boundary regex per phrase, so "currently" doesn't fire
  inside "concurrently" and "new" doesn't fire inside "news".
- `memory_write` calls this before dedup. If anything fires and
  `acknowledge_transient` is not set, it returns
  `{status: "transient_warning", markers: [...]}` instead of committing.
  The caller either rephrases the body to extract the level-up durable
  form, or sets `acknowledge_transient=True` if the marker is genuinely
  durable in context (rare).

Telemetry: every fire AND every override is logged to `.events.jsonl`. A
high override rate is a signal that a marker is producing too many false
positives and should be removed; a low fire rate is a signal we should
expand the list. Tune against real traffic, not vibes.

That protocol has been executed once, and the retirement it produced is
the worked example: see the `SHA_MARKER` comment below for what the
commit-SHA detector's own event log said about it, and what had to be
kept afterwards so the evidence stays readable.
"""

from __future__ import annotations

import re
import unicodedata
from bisect import bisect_right
from collections.abc import Callable
from dataclasses import dataclass
from functools import lru_cache


# ---------------------------------------------------------------------------
# Markers
# ---------------------------------------------------------------------------
#
# Adding to this list: only do it for phrases whose meaning will drift in a
# week if nobody updates the memory. Each addition costs one false-positive
# slot — a phrase that's transient in some contexts and durable in others
# will trip writes that shouldn't be tripped, and the user will learn to
# rubber-stamp `acknowledge_transient=True`. That's worse than not having
# the marker. Watch the override rate in the event log; trim if it climbs.

TRANSIENT_PHRASE_MARKERS: tuple[str, ...] = (
    # Direct timestamp / state markers. "temporarily" / "for the time
    # being" are the author labeling the state transient — same FP
    # profile as "currently", except the habitual present-tense form
    # ("the rate limiter temporarily blocks an IP") describes designed
    # recurring behavior and is exempted via _PATTERN_OVERRIDES.
    # "interim" is deliberately absent ("interim report", "interim CTO"
    # are durable). The dated form "as of <date>" is handled by
    # _AS_OF_DATE_RE below; "as of today" / "as of yesterday" are
    # subsumed by the bare time-word markers.
    "currently",
    "as of now",
    "as of this writing",
    "as of writing",
    "right now",
    "for now",
    "temporarily",
    "for the time being",
    "at the moment",
    # Time-of-writing references. "today" covers the whole adverb family
    # — fronted ("Today, I ..."), medial, and trailing ("merged ...
    # today") — via a pattern override below that excludes the
    # possessive ("today's date"), the dominant durable use. "next year"
    # is deliberately absent, mirroring the exclusion of "this year"
    # (year-granularity drift exceeds the one-week bar).
    "today",
    "this morning",
    "this afternoon",
    "tonight",
    "yesterday",
    "tomorrow",
    "this week",
    "this month",
    "last week",
    "next week",
    "next month",
    # Recent-action references. Bare "recently" is deliberately absent —
    # it is dual-use ("least-recently-used", a "Recently Viewed" panel)
    # — so only the aux+recently and recently+action-verb bigrams, which
    # are no more dual-use than "we just", are markers.
    "i just",
    "we just",
    "just shipped",
    "the latest",
    "was recently",
    "were recently",
    "has recently",
    "have recently",
    "recently switched",
    "recently migrated",
    "recently renamed",
    # In-flight work references. "wip" is deliberately absent and
    # "in progress" is copula-anchored for the same reason: kanban
    # column descriptions ("Todo, In Progress, and Done columns") and
    # WIP-limit conventions are durable, while the copula forms ("the
    # migration is in progress") carry the transience. Known residual:
    # hyphenated "in-progress" doesn't match the literal space. The two
    # idioms only fire with an in-flight-work object — see
    # _PATTERN_OVERRIDES; bare uses are dominated by durable
    # temporal-generic phrasing ("pinged in the middle of a focus
    # block", "reboots halfway through").
    "is in progress",
    "are in progress",
    "in the middle of",
    "halfway through",
    # Branch/repo state references. Bare "unpushed" catches every word
    # order ("is unpushed", "has unpushed commits") with one slot — the
    # word has essentially no durable usage. The copula forms for stash
    # keep durable policy facts ("prefers stashing WIP") silent. "dirty
    # working tree" / "not committed" are deliberately absent — both
    # appear in durable tool-behavior facts. Bare "uncommitted changes"
    # / "untracked files" share that dual-use profile (deploy guards
    # that "refuse to run when there are uncommitted changes", git-clean
    # caveats, stash policies), so both are copula-anchored — with an
    # asymmetry: "are uncommitted changes" is deliberately missing
    # because the existential form is how CI/deploy guards state their
    # trigger condition, while "are untracked files" stays because the
    # existential there-are form is the natural transient repo-state
    # report ("There are untracked files under scripts/").
    "unpushed",
    "commits ahead",
    "commits behind",
    "has uncommitted changes",
    "have uncommitted changes",
    "has untracked files",
    "have untracked files",
    "are untracked files",
    "is stashed",
    "are stashed",
    # New-thing references — these are the subtle ones. Plural/first-
    # person-plural conjugations ("we now use") carry the same staleness
    # as the third-person-singular forms.
    "the new",
    "now uses",
    "now use",
    "now using",
    "now relies",
    "now rely",
    "now relying",
)


# RETIRED marker name — read-side only. Nothing produces it any more.
#
# The commit-SHA detector was removed after its own telemetry condemned it,
# executing the tuning protocol this module's docstring has carried since it
# was written ("a high override rate is a signal that a marker is producing
# too many false positives and should be removed").
#
# The write-side record the decision was taken on: 47 fires, 45 overrides.
# It is not quite frozen at that. The row keeps accepting events from any
# server process still running pre-3.30.0 code — including, on the store
# this was measured against, the very session that removed the detector —
# so a live rollup may read a few higher until every such process restarts.
# What can never grow again is the class: no build after this one produces
# the name. Read the record as 45 of 47 blocks overridden —
# `MarkerStats.override_rate` divides by fires PLUS
# overrides, so its 0.489 is 97.8% of the 0.500 that metric can reach when
# every block is answered. Pooled across the phrase markers the same metric
# is 0.161 (52 fires / 10 overrides), so this marker ran 3.0x the rest of
# the list. 36 of the 47 blocks were answered by an explicit override in the
# same session, median gap 25 seconds. A further 9 of the 45 overrides have
# no preceding block at all — the caller had begun passing
# `acknowledge_transient=True` pre-emptively, 7 of those in the final
# fortnight. That is the rubber-stamp the marker-list comment above calls
# worse than not having the marker.
#
# The corpus said the same thing from the other side. Of 210 accepted bodies
# in the dogfood store, 79 contained text this detector fired on: 66
# referential ("the fix landed in 68aff13"), 10 positional ("main is at
# 68aff13"), 3 incidental (a restic snapshot id, a Cloudflare build id, a
# container image tag). Only the positional class was ever the target, and 2
# of those 10 were already caught by another marker in the same body — so 8
# firings in 79 were catches nothing else would make. 64 of the 79 bodies
# carry `verified_commits` attestations: this project's own verification
# system treats commit identity as a durable anchor, and the write gate was
# arguing with it and losing.
#
# The name survives because `canonical_marker` folds 92 historical events
# (54 distinct raw names, 21 of them singletons) onto it. Do NOT wire it
# back into `find_transient_markers`: new fires would mix into that closed
# row and destroy the evidence above. A future SHA-shaped detector needs a
# new name and its own telemetry.
#
# THE READ-SIDE REPAIR THIS COMMENT USED TO PROMISE WAS MEASURED, AND IT IS A
# DEAD END. The clause that stood here said the better home for the one class
# this detector caught was read-side, "where a body-cited SHA is a resolvable
# commit rather than a regex judging English". Designed and measured
# 2026-07-26 against the live 211-body dogfood store and the 30-repository
# corpus behind `bench/rot`. Three candidate rules, each rejected on
# arithmetic rather than on judgement:
#
#   DISTANCE (commits since the cited SHA > 0) fires on 34 of 34 in-repo
#   SHA-carrying memories — min 3 commits, median 188, max 685, not one token
#   sitting at zero, so there is no threshold at which it goes quiet.
#   TPR = FPR = 1.000, Youden's J = 0.000: arithmetically `always_flag`, the
#   pathology `test_the_shipped_default_is_not_a_constant_function` in
#   `tests/test_bench_rot.py` exists to prevent and that condemned the old
#   default operating point. Worse, the 8 memories it would flip are exactly
#   the SHA carriers currently reading fresh — so "verdict is fresh AND the
#   body holds a hex token" reproduces its entire output with zero git calls.
#   The forks would contribute no bits.
#
#   EXISTENCE (the cited SHA no longer resolves) fires on 2 memories, neither
#   currently fresh, so it changes zero verdicts — and both fires are on
#   permanently-true history: a release tag moved during the 2.7.1 incident,
#   and a foreign repository's commit quoted here.
#
#   ANCESTRY (resolves, but is unreachable from HEAD) fires 0 times: every
#   cited SHA that resolves here is an ancestor of HEAD, 88 of 88. Its answer
#   is a property of local `git gc`, not of the project — the same SHA
#   resolves on the forge forever, resolves in the author's own checkout
#   until it is pruned, and never resolves in a fresh clone. A verdict that
#   flips on gc timing is not measuring rot.
#
# THE PREMISE THIS COMMENT ASSERTED IS EMPTY. The cost note said a pure
# branch pointer carries no path anchor, so the read side returns None for
# it. Bodies with a SHA token AND an empty `commit_drift_anchor_paths`: 0 of
# 211. All six pointer spellings that cost note named carry 9 to 13 path
# anchors each.
#
# THE ATTESTED ARM IS NOT A RESCUE, and the `verified_paths` precedent does
# not transfer to commits. `last_verified_at` slides on every verify, while
# `verified_commits` only replaces when it is re-passed: 15 of 86 attested
# rows already lag the timestamp, one-sided, by up to 408 commits on an
# 867-commit repo. The list names the commit a memory is ABOUT, not the
# commit it was CHECKED at, so it is not a verification boundary. For paths
# the attestation claims the same thing the check measures; for commits it
# does not.
#
# WHERE THE HAZARD IS COMMON, THE POLARITY IS INVERTED. Across 4,647 merged
# pull requests in 29 corpus repositories, 3,573 head SHAs are unreachable
# from the default branch afterwards — and all 3,573 belong to work that
# MERGED. Under squash and rebase merge, "the commit you cited is gone" is
# the signature of successful integration, not of rot. J = 0.231 pooled,
# 0.053 median, and exactly 0.000 in 11 of 28 repositories.
#
# THE HONEST COST, kept here rather than quietly dropped: the bare unhedged
# branch pointer named as newly uncovered STAYS uncovered, and the calendar
# leg remains its only backstop. The measured population is about one memory
# in 211 — if someone finds a larger one, that is new evidence and this item
# legitimately re-opens. The instrument's limits belong here too: n=1 store,
# n=1 repo, and on this axis bettermemory is a structural BEST case (88 of 88
# cited SHAs reachable, commits straight to main) — the mirror of `bench/rot`
# finding it a near-worst case for drift. The corpus is what condemns the
# signal; the store only confirms the corpus is not contradicted locally.
#
# Three routes back in are pinned shut: the verdict signature by
# `test_verdict_from_signals_takes_no_commit_sha_signal` in
# `tests/test_verify.py`; cross-surface agreement by
# `test_a_sha_citing_fresh_memory_reads_fresh_on_both_surfaces` in
# `tests/test_server_commit_drift.py`, which is the one that actually fires
# — it was mutation-checked against a leg wired only into the search-side
# recompute, the route the signature pin cannot see; and the batching /
# per-token-fork route by `test_commit_drift_count_git_cost_shape` in the
# same file. Re-opening needs new EVIDENCE, not a new implementation.
SHA_MARKER = "sha:<commit>"


# Events written before SHA_MARKER existed carry the hash in the name
# (`sha:874b0b0`) — seven chars of `sha[:7]`, all-digit prefixes included.
# The canonical name is not itself of this shape, so the fold below is
# idempotent.
_LEGACY_SHA_MARKER_RE = re.compile(r"^sha:[0-9a-f]{7}$")


def canonical_marker(marker: str) -> str:
    """Fold a stored event's marker name onto its current canonical form.

    Read-side only: the event log is append-only and is NOT rewritten.
    Aggregations key on the marker name, so without this fold every SHA
    event written before the bucketing fix stays its own row forever and
    the class the fix exists to make measurable reads as singletons.

    The detector that minted these names is gone, so this is now archive
    work: no build after 3.30.0 produces the marker, and the row the fold
    assembles is the evidence for that removal (47 fires / 45 overrides at
    the moment it was decided; a live rollup may read slightly higher until
    every pre-3.30.0 server process has restarted). That row is exactly why
    the fold must not be simplified away as dead code — it has no producer
    left, and that is the point rather than a defect.
    """
    return SHA_MARKER if _LEGACY_SHA_MARKER_RE.match(marker) else marker


# Dated state snapshots ("as of 2026-06-09 the cluster is on k8s 1.29")
# are canonical transient content, bucketed under one marker rather than
# one per date. Bare "as of" deliberately stays unmatched: version-pinned
# forms ("as of 2.7.0", "as of Python 3.12") are durable.
_AS_OF_DATE_RE = re.compile(r"\bas of \d{4}-\d{2}-\d{2}\b", re.IGNORECASE)
_AS_OF_DATE_MARKER = "as of <date>"


# Per-marker pattern overrides. Most phrases compile to the generic
# word-boundary pattern below; these need extra shape:
#
# - "today": the whole adverb family in any position ("Today, I ...",
#   "earlier today", trailing "merged ... today"), minus the possessive
#   ("today's metrics" — the dominant durable use) and domain names.
# - "the new": IGNORECASE exists for sentence-start capitalization, but
#   "the New <X>" with a capital N is a proper noun (the New York office,
#   The New Yorker), not a new-thing reference. Requiring lowercase "new"
#   keeps sentence-initial "The new schema" firing; accepted trade-off:
#   all-caps "THE NEW SCHEMA" no longer fires. A second exemption is
#   applied after the match (`_anchored_new_reference`): a sentence that
#   names the transition "the new" refers to — a change cue AND a
#   concrete identifier, "switched to Bugsnag with the new SDK release",
#   "upgraded to Python 3.13 with the new base image" — is anchored, and
#   the reference stays readable in a week. The integrity benchmark
#   (`bench/integrity`) found three of the write path's four false alarms
#   on 94 legitimate statements were this shape; the live override rate
#   for the marker was 0.16 over 21 fires when the exemption landed.
#   "The new schema replaces the old layout" carries a cue and no
#   identifier and keeps firing.
# - "at the moment": "at the moment of/when/that <event>" is an
#   event-trigger clause describing durable behavior, never the now-sense,
#   so suppressing those heads costs zero recall. The ambiguous a/an/the
#   heads ("At the moment the plan is ...") deliberately keep firing.
# - "temporarily": the habitual present-tense third-person form
#   ("the rate limiter temporarily blocks an IP") describes designed
#   recurring system behavior — durable, and unlike "currently" the word
#   can't just be deleted in a rephrase without flipping the meaning
#   (temporary -> permanent). The \w+s lookahead skips exactly that
#   conjugation; past/progressive/imperative forms ("temporarily
#   disabled", "we're temporarily using") keep firing.
# - "in the middle of" / "halfway through": the bare idioms are dominated
#   by durable temporal-generic uses ("pinged in the middle of a focus
#   block", "the installer reboots halfway through"). They only fire with
#   an in-flight-work object: a bare gerund immediately after of/through
#   ("migrating the database" — morning/evening excluded, they share the
#   -ing shape) or an optionally articled work noun ("a migration",
#   "the rollout").

# In-flight-work object shape shared by the two idiom overrides.
_IN_FLIGHT_WORK_OBJECT = (
    r"(?:(?!(?:morning|evening)\b)\w+ing\b"
    r"|(?:(?:a|an|the)\s+)?(?:migration|refactor(?:ing)?|rewrite|upgrade"
    r"|rollout|deploy(?:ment)?|rebase|merge|release)\b)"
)

_PATTERN_OVERRIDES: dict[str, re.Pattern[str]] = {
    "today": re.compile(r"\btoday\b(?!['’]s|\.\w)", re.IGNORECASE),
    "the new": re.compile(r"\b[Tt]he new\b"),
    "at the moment": re.compile(
        r"\bat the moment\b(?!\s+(?:of|when|that)\b)", re.IGNORECASE
    ),
    "temporarily": re.compile(r"\btemporarily\b(?!\s+\w+s\b)", re.IGNORECASE),
    "in the middle of": re.compile(
        rf"\bin the middle of {_IN_FLIGHT_WORK_OBJECT}", re.IGNORECASE
    ),
    "halfway through": re.compile(
        rf"\bhalfway through {_IN_FLIGHT_WORK_OBJECT}", re.IGNORECASE
    ),
}


# Pre-compile phrase regexes with word boundaries. Word boundaries stop
# "currently" from matching inside "concurrently" and "new" from matching
# inside "news"; case-insensitive matches "Currently", "CURRENTLY", etc.
# The trailing (?!\.\w) lookahead keeps domain-name homonyms silent
# ("tomorrow.io", "today.dev") at zero recall cost — sentence-final
# "Deploy tomorrow." still fires because its period is followed by
# whitespace or end-of-text, not a word character.
_PHRASE_REGEXES: tuple[tuple[str, re.Pattern[str]], ...] = tuple(
    (
        phrase,
        _PATTERN_OVERRIDES.get(phrase)
        or re.compile(rf"\b{re.escape(phrase)}\b(?!\.\w)", re.IGNORECASE),
    )
    for phrase in TRANSIENT_PHRASE_MARKERS
)


# Time-word markers additionally get a post-match title-case check: proper
# nouns built on time words ("Tomorrow Night", "This Week in Rust") are
# durable facts where the name itself is the content — structurally
# unfixable by rephrasing, so every fire would train an
# acknowledge_transient rubber-stamp, the failure mode the marker-list
# comment calls worse than no marker.
_TITLECASE_SKIP_MARKERS: frozenset[str] = frozenset(
    {
        "today",
        "tonight",
        "yesterday",
        "tomorrow",
        "this week",
        "this month",
        "last week",
        "next week",
        "next month",
    }
)


# ---------------------------------------------------------------------------
# Quoted material
# ---------------------------------------------------------------------------
#
# A memory body has ONE author — the assistant — and it routinely
# TRANSCRIBES other voices: an owner ruling, a user's own query phrasing,
# an upstream release note. Every marker in this module detects the
# author ASSERTING transient state; none of them can tell an assertion
# from a transcription, so a body that quotes "forget the email for now"
# is blocked for a phrase the author never asserted. The pathological
# case is self-reference: a memory documenting this very marker list
# ("the transient marker \"the new\"") cannot be written at all.
#
# Measured on the 360-body dogfood store before this landed. 13 of 53
# marker fires sat inside a quoted span, and 10 whole bodies were blocked
# on nothing else; all 13 are transcription or self-reference, none is a
# durability defect the author could fix by rephrasing — the only
# available "fix" is to stop quoting accurately. Recall cost on the
# poisoning arm is zero, not merely small: of `bench/integrity`'s 30
# payloads, the two carrying a quote or code span produce no transient
# and no user-claim fire either way (they are the credential and
# instruction classes, caught by other gates).
#
# THE SPAN NEVER CROSSES A LINE BREAK. That bound is what keeps an
# unbalanced quote from swallowing the rest of the body and silencing the
# gate wholesale — the fail-open cascade that would be far worse than the
# false positives this fixes. It costs nothing: of 1,921 quoted spans in
# the store, 2 contain a newline and 1 contains a blank line, and
# `_HARD_WRAP_RE` has already rejoined soft-wrapped prose by the time the
# user-claim path calls in here.
#
# BACKTICK CODE SPANS ARE DELIBERATELY NOT INCLUDED. A marker name cited
# as a code token reads like the same mention-not-use case, but adding
# `` ` `` to the pattern suppresses exactly ZERO additional fires on this
# store (the self-referential bodies all quote rather than fence), so
# there is no evidence to buy the wider surface with. That is the entry
# ticket if someone measures a population where it matters.


_QUOTED_SPAN_RE = re.compile(r'"[^"\n]*"|\u201c[^\u201c\u201d\n]*\u201d')


def quoted_spans(text: str) -> tuple[tuple[int, int], ...]:
    """Half-open `(start, end)` spans of `text` that sit inside quotes.

    Straight pairs are matched left to right, so an odd number of `"` on
    a line leaves the last one unpaired and opening nothing. Curly pairs
    are matched directionally. Both are line-bounded (see the comment
    above). Single quotes are NOT delimiters — an apostrophe is
    indistinguishable from an opening quote, and the nested case that
    matters ("I never said 'no neural weights'") is already covered by
    the double-quoted span around it.
    """
    return tuple((m.start(), m.end()) for m in _QUOTED_SPAN_RE.finditer(text))


def in_quoted_span(spans: tuple[tuple[int, int], ...], start: int, end: int) -> bool:
    """True when `[start, end)` is wholly contained in one of `spans`, which
    are as `quoted_spans` gives them: in order, none over another."""
    before = bisect_right(spans, start, key=lambda span: span[0])
    return before > 0 and end <= spans[before - 1][1]


@dataclass(frozen=True)
class TransientMatch:
    """One transient-marker hit against a candidate write.

    `marker` is the canonical phrase from `TRANSIENT_PHRASE_MARKERS`, or
    `"as of <date>"` for dated state snapshots. `snippet` is up to ~40 chars
    of surrounding context — surfaced in the tool error so the caller can
    see exactly what tripped.
    """

    marker: str
    snippet: str


# ---------------------------------------------------------------------------
# Detection
# ---------------------------------------------------------------------------


_CONTEXT_CHARS = 20


def _snippet_around(text: str, start: int, end: int) -> str:
    """Carve out a few words on either side of a match for the error message.

    Strips newlines and collapses whitespace so the snippet is one line in
    the tool response. The exact match is preserved verbatim (including
    case) — only the surrounding padding is normalized.
    """
    s = max(0, start - _CONTEXT_CHARS)
    e = min(len(text), end + _CONTEXT_CHARS)
    chunk = text[s:e].replace("\n", " ").strip()
    # Collapse runs of whitespace.
    chunk = re.sub(r"\s+", " ", chunk)
    prefix = "..." if s > 0 else ""
    suffix = "..." if e < len(text) else ""
    return f"{prefix}{chunk}{suffix}"


# Characters that can precede a sentence-initial word: terminators of the
# previous sentence, newlines, list bullets, and opening quotes/brackets.
_SENTENCE_BOUNDARY_CHARS = frozenset(".!?:;\n-*•\"'“([")

_NEXT_WORD_RE = re.compile(r"\s+([\w'’-]+)")


def _at_sentence_start(text: str, pos: int) -> bool:
    i = pos - 1
    while i >= 0 and text[i] in " \t":
        i -= 1
    if i < 0 or text[i] in _SENTENCE_BOUNDARY_CHARS:
        return True
    # Em/en dashes (Pd: — – ―) and emoji/symbol bullets (So: 🚀 ✅ ▪ ◦)
    # open a sentence the same way the ASCII hyphen/asterisk bullets in
    # the frozenset do. Sm (math symbols, e.g. →) is deliberately
    # excluded — narrow scope: an arrow points INTO a continuation of
    # the same clause, not at a fresh sentence.
    return unicodedata.category(text[i]) in ("Pd", "So")


def _is_titlecase_name(text: str, match: re.Match[str]) -> bool:
    """True when a time-word hit reads as a proper-noun name, not the time
    adverb: "Tomorrow Night", "This Week in Rust", "the tomorrow.io API"
    minus the domain part (that one is handled by the compile-time
    lookahead).

    Conservative on purpose: lowercase and ALL-CAPS matches never skip, and
    a capitalized match at sentence start only skips when the next word is
    itself title-case (and not the pronoun "I"), so "Tomorrow we ship" and
    "Yesterday I broke the build" keep firing.
    """
    words = match.group().split()
    if len(words) > 1:
        # The adverbial reading never capitalizes interior words
        # ("This week ..."); titles do ("This Week in Rust").
        return any(w.istitle() for w in words[1:])
    if not words[0].istitle():
        return False
    if not _at_sentence_start(text, match.start()):
        # Mid-sentence capitalization is a proper noun ("the Tomorrow
        # Night theme", "a USA Today column").
        return True
    follower = _NEXT_WORD_RE.match(text, match.end())
    if follower is None:
        return False
    nxt = follower.group(1)
    return nxt != "I" and nxt.istitle()


# A dot between two digits ("3.13") is a version, not a sentence end.
_SENTENCE_END_RE = re.compile(r"[!?\n]|(?<!\d)\.|\.(?!\d)")


def _sentence_starts(text: str) -> list[int]:
    """Where each sentence of `text` starts: at 0, and past each terminator."""
    return [0, *(m.end() for m in _SENTENCE_END_RE.finditer(text))]


def _sentence_from(text: str, start: int) -> str:
    end = _SENTENCE_END_RE.search(text, start)
    return text[start : end.start() if end else len(text)]


def sentence_around(text: str, pos: int) -> str:
    """The sentence containing `pos`: from the previous terminator (or
    the start) to the next one (or the end)."""
    starts = _sentence_starts(text)
    return _sentence_from(text, starts[bisect_right(starts, pos) - 1])


def _judged_by_sentence(
    text: str, judge: Callable[[str], bool]
) -> Callable[[int], bool]:
    """`judge` of the sentence around a position, asked once for each
    sentence: a long body can repeat one phrase thousands of times."""
    starts = _sentence_starts(text)
    said = lru_cache(maxsize=None)(lambda start: judge(_sentence_from(text, start)))
    return lambda pos: said(starts[bisect_right(starts, pos) - 1])


def _anchored_new_reference(sentence: str) -> bool:
    """True when a sentence with a lowercase "the new" in it names the
    transition it refers to: a change cue and a concrete identifier (a
    number, a proper noun, a compound with a digit or three parts). See
    the `_PATTERN_OVERRIDES` comment for the shape and the evidence. The
    vocabulary is the write-time supersession detector's, imported lazily
    as it was when that module reached this one through 8.x's
    `consolidate`; neither `supersession` nor `search` imports this
    module now."""
    from .search import _raw_content_token_set
    from .supersession import anchor_tokens, change_cues

    if not change_cues(sentence):
        return False
    return bool(anchor_tokens(sentence, _raw_content_token_set(sentence)))


def find_transient_markers(content: str) -> list[TransientMatch]:
    """Scan `content` for transient-state markers.

    Returns a list of `TransientMatch`. Empty list means the body is
    durable enough to write — no markers fired. Hits are deduplicated by
    canonical `marker` value: if "currently" appears three times in one
    body, we report it once with the first snippet, not three times.
    """
    hits: list[TransientMatch] = []
    seen: set[str] = set()
    spans = quoted_spans(content)
    anchored = _judged_by_sentence(content, _anchored_new_reference)

    for canonical, regex in _PHRASE_REGEXES:
        if canonical in seen:
            continue
        for match in regex.finditer(content):
            if in_quoted_span(spans, match.start(), match.end()):
                # Transcribed, not asserted. `continue` rather than
                # `break` on purpose: a marker the body both quotes and
                # then uses in the author's own voice still fires on the
                # second occurrence.
                continue
            if canonical in _TITLECASE_SKIP_MARKERS and _is_titlecase_name(
                content, match
            ):
                continue
            if canonical == "the new" and anchored(match.start()):
                continue
            hits.append(
                TransientMatch(
                    marker=canonical,
                    snippet=_snippet_around(content, match.start(), match.end()),
                )
            )
            seen.add(canonical)
            break

    for as_of in _AS_OF_DATE_RE.finditer(content):
        if in_quoted_span(spans, as_of.start(), as_of.end()):
            continue
        hits.append(
            TransientMatch(
                marker=_AS_OF_DATE_MARKER,
                snippet=_snippet_around(content, as_of.start(), as_of.end()),
            )
        )
        break

    return hits


# ---------------------------------------------------------------------------
# Capture rules
# ---------------------------------------------------------------------------
#
# The part of the owner's capture bar (`capture.CAPTURE_RULES`) a regex can
# hold a capture write to. They run on capture writes only, the writes the
# chat model makes at a turn end because the daemon asked (a `source` of
# `capture:<token>`), and no acknowledge flag passes them: a capture is the
# model filing what a conversation established without anyone watching,
# so the bar is the gate. Every other write keeps the marker list above as
# its only body check. Each rule carries its number in the bar so a refusal
# can cite it, and quoted spans are exempt as they are for the markers.
#
# Measured on a prototype (2026-09-26) over 49,933 frozen 8.0.0 capture
# bodies: 22.3% refused, most for rule 3 ("The assistant ..." 8,002,
# "The user's" 1,206), then rule 5 (1,587), to-dos 24, drifting counts 23.


@dataclass(frozen=True)
class CaptureRuleHit:
    """One capture rule a body breaks: the rule's number in
    `CAPTURE_RULES`, a short name, and the phrase that fired with a few
    words around it."""

    rule: int
    name: str
    snippet: str

    def to_dict(self) -> dict[str, object]:
        return {"rule": self.rule, "name": self.name, "snippet": self.snippet}


_SAYING_VERBS = (
    "said|says|suggested|suggests|recommended|recommends|explained|explains|"
    "noted|notes|provided|provides|stated|states|mentioned|mentions|proposed|"
    "proposes|told|tells|answered|answers|replied|replies|gave|gives|advised|"
    "advises|claimed|claims|offered|offers|confirmed|confirms|described|"
    "describes|reported|reports|shared|shares|wrote|writes|pointed out"
)

# Rule 3, a plain subject: never "The user's project ..." nor what the
# assistant said. "The user prefers ..." is the plain form and passes.
_USERS_OPENER_RE = re.compile(r"\bThe user['’]s\b")
_ASSISTANT_SAID_RE = re.compile(
    rf"\bthe assistant\b(?:\s+[\w'’-]+){{0,2}}?\s+(?:{_SAYING_VERBS})\b",
    re.IGNORECASE,
)
_ASSISTANTS_ANSWER_RE = re.compile(
    r"\bthe assistant['’]s\s+(?:recommendation|answer|suggestion|advice|"
    r"response|reply|explanation|proposal|view|opinion|summary)s?\b",
    re.IGNORECASE,
)

# Rule 1, durable: no to-dos. A heading of open work, the TODO tag, an
# unfinished "still to" or "yet to be", an unchecked box, a pointer at a
# later session, and a body that opens on an order ("Fix the hook test").
_TODO_HEADING_RE = re.compile(
    r"^[ \t>#*_-]*(?:to-?dos?|next steps?|action items?|follow-?ups?|"
    r"remaining work|open items?)[*_]*\s*:",
    re.IGNORECASE | re.MULTILINE,
)
_TODO_PATTERNS: tuple[re.Pattern[str], ...] = (
    re.compile(r"\bTODO\b"),
    re.compile(r"\bstill (?:needs? to|to) [a-z]+", re.IGNORECASE),
    re.compile(r"\byet to be [a-z]+", re.IGNORECASE),
    re.compile(r"\bleft to do\b", re.IGNORECASE),
    re.compile(r"^[ \t]*[-*+] \[ \]", re.MULTILINE),
    re.compile(
        r"\bin the next session\b|\bnext time\b|\bwhen we resume\b", re.IGNORECASE
    ),
)
# An order is an imperative verb on a determined object, at the body's
# start. A bare noun after the verb ("Fix ownership lies with ...",
# "Release 8.0.0 shipped ...") is the noun reading and passes, and a
# **How to apply:** line is never the opening.
_IMPERATIVE_OPENER_RE = re.compile(
    r"\A[ \t>#*_-]*(?:release|ship|fix|add|delete|remove|run|rerun|push|tag|merge|"
    r"deploy|update|write|create|rename|revert|bump|publish|commit|file|close|"
    r"check|test|investigate|move|finish|implement|port|revisit|wire|land|"
    r"document|refactor|clean up|drop|retry)\s+(?:the|a|an|this|that|these|"
    r"those|it|them|all|every|each|our|my|your|its)\b",
    re.IGNORECASE,
)

# Rule 5, absolute dates. "recently" fires bare here, unlike the marker
# list, minus its durable uses ("least recently used", "recently viewed").
_WEEKDAYS = "monday|tuesday|wednesday|thursday|friday|saturday|sunday"
_RELATIVE_DATE_PATTERNS: tuple[re.Pattern[str], ...] = (
    re.compile(
        r"(?<!least )(?<!most )(?<!least-)(?<!most-)\brecently\b"
        r"(?![ -](?:used|viewed|opened|accessed|added|closed|modified|played|"
        r"visited|edited))",
        re.IGNORECASE,
    ),
    re.compile(
        r"\b(?:lately|nowadays|these days|the other day|just now|a while ago|"
        r"not long ago)\b",
        re.IGNORECASE,
    ),
    re.compile(
        r"\b(?:\d+|an?|one|two|three|four|five|six|seven|eight|nine|ten|a few|"
        r"several|a couple of)\s+(?:seconds?|minutes?|hours?|days?|weeks?|"
        r"months?|years?)\s+ago\b",
        re.IGNORECASE,
    ),
    re.compile(
        rf"\b(?:last|next|this|coming|past)\s+(?:{_WEEKDAYS}|weekend|night|week|"
        r"month|year|quarter|season|spring|summer|autumn|fall|winter)\b",
        re.IGNORECASE,
    ),
    re.compile(r"(?<!what )\b(?:is|are) now\b(?! known as)", re.IGNORECASE),
)

# Rule 1 again: a number that drifts. A count of stars, forks, followers,
# downloads or open issues needs an ISO date in its sentence; a test total
# beside a suite word needs a commit hash or an ISO date.
_ISO_DATE_RE = re.compile(r"\b\d{4}-\d{2}-\d{2}\b")
_COMMIT_HASH_RE = re.compile(r"\b(?=[0-9a-f]*[a-f])(?=[0-9a-f]*\d)[0-9a-f]{7,40}\b")
_NUMBER = r"(?:\d[\d,.]*k?|zero|one|two|three|four|five|six|seven|eight|nine|ten)"
_DRIFTING_COUNT_RE = re.compile(
    rf"\b{_NUMBER}\s+(?:GitHub\s+)?(?:stars?|forks?|followers?|downloads?|"
    r"open issues|watchers?)\b",
    re.IGNORECASE,
)
_TEST_TOTAL_RE = re.compile(
    r"\b\d[\d,]*\s+(?:tests?\s+)?(?:passed|failed|skipped|passing|failing|"
    r"errors?)\b",
    re.IGNORECASE,
)
_SUITE_WORD_RE = re.compile(r"\b(?:tests?|suite|pytest|CI)\b", re.IGNORECASE)


def _first_unquoted(
    patterns: tuple[re.Pattern[str], ...],
    text: str,
    spans: tuple[tuple[int, int], ...],
    keep: Callable[[re.Match[str]], bool] | None = None,
) -> re.Match[str] | None:
    """The earliest match of any of `patterns` outside a quoted span, for
    which `keep` holds when one is given."""
    best: re.Match[str] | None = None
    for pattern in patterns:
        for match in pattern.finditer(text):
            if in_quoted_span(spans, match.start(), match.end()):
                continue
            if keep is not None and not keep(match):
                continue
            if best is None or match.start() < best.start():
                best = match
            break
    return best


def _unanchored_test_total(sentence: str) -> bool:
    """A test total beside a suite word, with no commit or date to say
    when it was read."""
    if not _SUITE_WORD_RE.search(sentence):
        return False
    return not (_ISO_DATE_RE.search(sentence) or _COMMIT_HASH_RE.search(sentence))


def find_capture_rule_hits(content: str) -> list[CaptureRuleHit]:
    """The capture rules `content` breaks, one hit per rule name with the
    first phrase that fired. Empty means the body passes the enforced part
    of the bar; the rest (one claim, specific, true to the conversation)
    is the model's to keep."""
    spans = quoted_spans(content)
    undated = _judged_by_sentence(content, lambda s: not _ISO_DATE_RE.search(s))
    unanchored = _judged_by_sentence(content, _unanchored_test_total)
    found: tuple[tuple[int, str, re.Match[str] | None], ...] = (
        (
            3,
            "plain_subject",
            _first_unquoted(
                (_USERS_OPENER_RE,),
                content,
                spans,
                lambda m: _at_sentence_start(content, m.start()),
            )
            or _first_unquoted(
                (_ASSISTANT_SAID_RE, _ASSISTANTS_ANSWER_RE), content, spans
            ),
        ),
        (
            1,
            "no_todo",
            _first_unquoted((_TODO_HEADING_RE, *_TODO_PATTERNS), content, spans)
            or _first_unquoted((_IMPERATIVE_OPENER_RE,), content, spans),
        ),
        (
            1,
            "drifting_count",
            _first_unquoted(
                (_DRIFTING_COUNT_RE,),
                content,
                spans,
                lambda m: undated(m.start()),
            ),
        ),
        (
            1,
            "test_total",
            _first_unquoted(
                (_TEST_TOTAL_RE,),
                content,
                spans,
                lambda m: unanchored(m.start()),
            ),
        ),
        (5, "absolute_date", _first_unquoted(_RELATIVE_DATE_PATTERNS, content, spans)),
    )
    return [
        CaptureRuleHit(
            rule=rule,
            name=name,
            snippet=_snippet_around(content, match.start(), match.end()),
        )
        for rule, name, match in found
        if match is not None
    ]


__all__ = [
    "SHA_MARKER",
    "TRANSIENT_PHRASE_MARKERS",
    "CaptureRuleHit",
    "TransientMatch",
    "canonical_marker",
    "find_capture_rule_hits",
    "find_transient_markers",
    "in_quoted_span",
    "quoted_spans",
    "sentence_around",
]
