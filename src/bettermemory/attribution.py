"""Phrase-match attribution of retrieved memories to assistant reply text.

The MCP contract asks the model to attach `claim_excerpts` on
`memory_record_use` when a retrieved memory shaped a sentence in the
reply. In practice models skip this step — the explicit form costs
three steps (tool call + construct parallel list + remember), the
auto-commit covers the basic case, and the model defaults to the
free path. The result is `memory_helped_rate` reading 0% in dogfood
not because the metric is broken but because the contract puts the
load-bearing audit data on AI behavior the AI doesn't naturally
produce.

The Stop hook closes this gap post-hoc. After every turn, the hook
already has the assistant's reply text (it reads the transcript for
silent-miss detection); the retrieved memories are visible in the
event log. For each retrieved memory, extract distinctive phrases
from its body and substring-match against the reply. When a phrase
matches, the hook can emit a `memory_record_use` event with
`outcome="applied"`, `claim_excerpts=[matched_phrase]`,
`attribution="hook"` — the same shape an explicit model call would
have produced, plus the attribution flag so a reader of the log can
distinguish heuristic attribution from model-explicit attribution.

This module is the matcher. Pure function, no I/O, no event recording
— that lives on the hook side. Returns one `AttributionMatch` per
(memory, matched-sentence) pair.

Heuristic precision over recall — better to miss a load-bearing
retrieval than to falsely attribute one. Thresholds tuned to keep
false positives low:

- Candidate sentences from the body must be ≥6 tokens AND ≥30 chars.
  Shorter or shallower sentences are statistically too likely to
  appear in arbitrary text.
- Substring match is case-insensitive and whitespace-normalised
  (collapse runs of whitespace to single space) so a paraphrased
  formatting difference doesn't break the match.
- Sentences where ≥80% of tokens are stopwords are filtered — a
  high-stopword sentence isn't distinctive enough to attribute on
  substring match alone.

A body that holds no such sentence is matched whole (`_short_candidates`):
most one-line facts ("The deploy branch is release-2.") are shorter, and a
text in Japanese or Chinese, written without spaces, is one token. The whole
of it, or a sentence of a text without spaces, has to stand in the reply on
word borders, or pass the containment tier, whose floor of four distinct
words holds for it as well. A match renews the memory's lifetime
(`lifetimes`), so without this one a reply that quoted it to the letter each
day did not keep it from lapsing.

One match per memory: the first matching sentence wins. The event log
records the matched sentence as the `claim_excerpt`, capped at 500
characters to match the `memory_record_use` contract.
"""

from __future__ import annotations

import re
import unicodedata
from dataclasses import dataclass

from .search_lexicon import _segment_unspaced


__all__ = ["AttributionMatch", "attribute_uses"]


@dataclass(frozen=True)
class AttributionMatch:
    """One phrase-match between a memory body and the assistant reply.

    `memory_id` is the matched memory. `claim_excerpt` is the
    body-sentence whose normalised form appeared in the reply text;
    capped at 500 chars to match the `memory_record_use` excerpt
    limit.
    """

    memory_id: str
    claim_excerpt: str


# Conservative stopword filter. Same shape as the search ranker's
# query-side filter — common English filler that doesn't carry
# attributive weight on its own. Kept frozen for cheap membership
# tests in the hot path.
_STOPWORDS = frozenset(
    {
        "a",
        "an",
        "the",
        "and",
        "or",
        "but",
        "if",
        "then",
        "is",
        "are",
        "was",
        "were",
        "be",
        "been",
        "being",
        "do",
        "does",
        "did",
        "have",
        "has",
        "had",
        "of",
        "to",
        "in",
        "on",
        "at",
        "by",
        "for",
        "with",
        "from",
        "as",
        "this",
        "that",
        "these",
        "those",
        "it",
        "its",
        "i",
        "you",
        "he",
        "she",
        "we",
        "they",
        "them",
        "us",
        "me",
        "my",
        "your",
        "his",
        "her",
        "their",
        "our",
        "not",
        "no",
        "yes",
        "can",
        "could",
        "would",
        "should",
        "may",
        "might",
        "will",
        "shall",
        "so",
        "than",
        "too",
        "very",
        "just",
        "also",
        "only",
        "any",
        "all",
    }
)

_MIN_TOKEN_COUNT = 6
_MIN_CHAR_COUNT = 30
_MAX_EXCERPT_CHARS = 500

# Containment tier (see `attribute_uses`). When a candidate sentence does not
# appear verbatim in the reply, it still matches if a high fraction of its
# distinct content (non-stopword) tokens do — the model paraphrased rather than
# quoted. Calibrated against realistic (memory, reply) pairs: genuine
# reflections land at >=0.8 containment, coincidental topical overlap at <=0.4.
# 0.60 sits in the empty gap between, well above the ~8% median overlap of
# unrelated pairs.
_MIN_CONTAINMENT = 0.60

# ...and at least this many distinct content tokens must overlap regardless of
# the ratio. Absolute floor so a short candidate can't clear the fraction on
# two or three coincidental words — this is the guard that rejects a deeply
# reworded paraphrase (high ratio over a tiny shared set). A pair of
# characters of a script written without spaces counts as half a token: a
# word there is about two of them, and "made at night" and "made at dawn"
# share four pairs.
_MIN_CONTAINMENT_TOKENS = 4

# Tokenizer for the containment tier: runs of letters, digits and
# underscores, matching the path/identifier shape memory bodies carry
# (src/foo.py -> src, foo, py). A run of a script written without spaces is
# read in pairs of characters, as the search reads it (`_segment_unspaced`).
_TOKEN_RE = re.compile(r"\w+")
# Sentences with >= this fraction stopwords are filtered out. 0.80
# allows a token-dense technical sentence ("the auth middleware lives
# in src/auth/middleware.py" — 8 tokens, 2 stopwords = 25% stopword)
# through while rejecting "this is the thing that we did and it was
# fine" (10 tokens, 9 stopwords = 90%).
_STOPWORD_RATIO_MAX = 0.80

# Sentence splitter. Splits on terminal punctuation followed by space,
# OR on one-or-more newlines. The trailing-space requirement preserves
# decimal numbers (1.5) and version strings (v2.6.0) — the dot there
# is followed by a digit, not whitespace. Abbreviations like "Dr.
# Smith" or "e.g. foo" DO split: that's accepted. Over-split is better
# than under-split for attribution because a longer sentence that
# fails the candidate filter at one boundary still has the same
# boundary tested from the other side, and memory bodies in this
# corpus rarely contain prose abbreviations of that shape.
_SENTENCE_SPLIT_RE = re.compile(r"(?:[.!?]\s+|\n+)")

# A body with no candidate sentence counts whole from this width on, a
# character of a script written without spaces as two: "Use Node 22" is
# eleven wide. Below it a match says nothing.
_MIN_SHORT_WIDTH = 10

# The first code point of the scripts written without spaces (CJK radicals
# on, through kana and the ideographs). A character from here on borders on
# any other: such a text has no word borders to look for.
_UNSPACED_FROM = 0x2E80

# The marks that end a sentence in those scripts, with no space after them.
_UNSPACED_ENDS = "\u3002\uff01\uff1f"

# Strip trailing punctuation tokens for the stopword ratio check, so
# "config." reads as "config" before lookup.
_PUNCT_STRIP_RE = re.compile(r"^[^\w]+|[^\w]+$")


def _candidate_sentences(body: str) -> list[str]:
    """Pull distinctive candidate sentences from a memory body.

    Each candidate satisfies all of:
    - length ≥ ``_MIN_CHAR_COUNT``,
    - token count ≥ ``_MIN_TOKEN_COUNT``,
    - stopword ratio < ``_STOPWORD_RATIO_MAX``.

    Returns sentences in body order, capped at ``_MAX_EXCERPT_CHARS``
    each so the resulting events stay within the `claim_excerpts`
    limit. Returns an empty list for empty / pathological bodies.
    """
    if not body:
        return []
    out: list[str] = []
    for raw in _SENTENCE_SPLIT_RE.split(body):
        sentence = raw.strip()
        if len(sentence) < _MIN_CHAR_COUNT:
            continue
        tokens = sentence.split()
        if len(tokens) < _MIN_TOKEN_COUNT:
            continue
        if _stopword_ratio(tokens) >= _STOPWORD_RATIO_MAX:
            continue
        # Strip terminal punctuation so a sentence ending in `.` still
        # matches against a reply that quoted the same content followed
        # by `—` or `,` or any other continuation. Mid-string `.` (paths
        # like `src/foo.py`, versions like `v1.5`) is preserved.
        cleaned = sentence.rstrip(".!?").strip()
        if len(cleaned) < _MIN_CHAR_COUNT:
            continue
        out.append(cleaned[:_MAX_EXCERPT_CHARS])
    return out


def _width(text: str) -> int:
    return sum(2 if ord(c) >= _UNSPACED_FROM else 1 for c in text)


def _short_candidates(body: str) -> list[str]:
    """What stands for a `body` that `_candidate_sentences` finds nothing
    in: the body itself without its closing marks, then, where it is written
    without spaces, each of its sentences. Each is at least
    `_MIN_SHORT_WIDTH` wide and under ``_STOPWORD_RATIO_MAX`` stopwords."""
    whole = body.strip().rstrip(".!?" + _UNSPACED_ENDS).strip()
    pieces = [whole]
    if any(ord(c) >= _UNSPACED_FROM for c in whole):
        lines = whole
        for mark in _UNSPACED_ENDS:
            lines = lines.replace(mark, "\n")
        parts = [part.strip() for part in lines.split("\n")]
        pieces += [part for part in parts if part != whole]
    return [
        piece[:_MAX_EXCERPT_CHARS]
        for piece in pieces
        if _width(piece) >= _MIN_SHORT_WIDTH
        and _stopword_ratio(piece.split()) < _STOPWORD_RATIO_MAX
    ]


def _stopword_ratio(tokens: list[str]) -> float:
    """The share of the non-empty `tokens` that are stopwords."""
    found = [_PUNCT_STRIP_RE.sub("", token).lower() in _STOPWORDS for token in tokens]
    return sum(found) / len(found)


def _stands_in(needle: str, haystack: str) -> bool:
    """Whether the normalized `needle` stands in `haystack` on word
    borders: "node 2" does not stand in "node 22"."""
    at = haystack.find(needle)
    while at >= 0:
        end = at + len(needle)
        if not (
            (at > 0 and _joined(haystack[at - 1], needle[0]))
            or (end < len(haystack) and _joined(needle[-1], haystack[end]))
        ):
            return True
        at = haystack.find(needle, at + 1)
    return False


def _joined(left: str, right: str) -> bool:
    """Whether two neighbouring characters belong to one word."""
    return all(
        ord(c) < _UNSPACED_FROM and (c.isalnum() or c == "_") for c in (left, right)
    )


def _normalize(text: str) -> str:
    """NFC-normalize + lowercase + collapse whitespace for fuzzy comparison.

    NFC normalization runs first so the same accented character compares
    equal regardless of how it was encoded — a memory body written with
    a precomposed "é" (U+00E9) matches a reply that spelled it as a base
    "e" plus a combining acute (U+0065 U+0301), and vice-versa. Without
    this, any non-ASCII memory text whose accent form differs from the
    reply silently fails every tier of the matcher.

    Whitespace collapse means a sentence that was hard-wrapped in the
    memory body still matches the same sentence reflowed in the
    assistant reply. Lowercasing prevents an isolated capitalization
    difference from breaking the match.
    """
    return re.sub(r"\s+", " ", unicodedata.normalize("NFC", text).lower()).strip()


def _content_token_set(text: str) -> frozenset[str]:
    """Distinct non-stopword tokens of `text`, lowercased.

    The unit of the containment tier: order- and duplication-insensitive, so a
    reply that reorders or rewords around the memory's distinctive vocabulary
    still overlaps it. Stopwords are dropped so common filler doesn't inflate
    the overlap.

    Tokenization runs on the NFC-normalized text (via ``_normalize``), so
    the two accent forms of "café" are one token, and without the marks that
    are left in it. Most vowels of Hindi and Thai are such marks and no word
    characters: each would end the run, and the single letters between them
    are in every reply.
    """
    letters = "".join(
        char
        for char in _normalize(text)
        if not unicodedata.category(char).startswith("M")
    )
    return frozenset(
        token
        for run in _TOKEN_RE.findall(letters)
        for token in _segment_unspaced(run)
        if token not in _STOPWORDS
    )


def attribute_uses(
    memories: dict[str, str],
    assistant_text: str,
) -> list[AttributionMatch]:
    """Find which retrieved memories' bodies overlap the assistant reply.

    ``memories`` maps memory_id → body. ``assistant_text`` is the
    flattened text of the assistant turn (no thinking / tool-use
    blocks). Returns one ``AttributionMatch`` per (memory, matched
    sentence) pair; a single memory produces at most one match (the
    first matching sentence wins) to keep the event log lean.

    Returns an empty list when ``assistant_text`` is empty, when
    ``memories`` is empty, or when no candidate sentence from any body
    appears in the reply.
    """
    if not assistant_text or not memories:
        return []
    haystack = _normalize(assistant_text)
    if not haystack:
        return []
    reply_tokens = _content_token_set(assistant_text)
    out: list[AttributionMatch] = []
    for memory_id, body in memories.items():
        if not body:
            continue
        sentences = _candidate_sentences(body)
        matches = _sentence_matches if sentences else _short_matches
        for sentence in sentences or _short_candidates(body):
            if matches(sentence, haystack, reply_tokens):
                out.append(
                    AttributionMatch(memory_id=memory_id, claim_excerpt=sentence)
                )
                break  # one match per memory; rest stay potential noise
    return out


def _sentence_matches(
    sentence: str, haystack: str, reply_tokens: frozenset[str]
) -> bool:
    """Is `sentence` reflected in the reply? Two tiers, precision-first.

    1. Verbatim — the normalized sentence appears as a substring of the
       (normalized) reply. The strongest signal; the original behaviour.
    2. Containment — at least ``_MIN_CONTAINMENT`` of the sentence's distinct
       content tokens appear in the reply, with at least
       ``_MIN_CONTAINMENT_TOKENS`` overlapping. Catches paraphrases that keep
       the memory's distinctive vocabulary but reword or reorder it, which the
       verbatim tier misses entirely (and which is how models actually use a
       memory — they paraphrase, they don't quote).

    The matched-token floor is the load-bearing precision guard: a deeply
    reworded paraphrase shares only a token or two with the memory, so it
    clears neither the floor nor (usually) the ratio.
    """
    needle = _normalize(sentence)
    if not needle:
        return False
    # Tier 1: verbatim substring.
    if needle in haystack:
        return True
    return _contained(sentence, reply_tokens)


def _short_matches(sentence: str, haystack: str, reply_tokens: frozenset[str]) -> bool:
    """`_sentence_matches` for one of `_short_candidates`, whose verbatim
    tier looks for word borders."""
    needle = _normalize(sentence)
    if not needle:
        return False
    return _stands_in(needle, haystack) or _contained(sentence, reply_tokens)


def _contained(sentence: str, reply_tokens: frozenset[str]) -> bool:
    """The containment tier of `_sentence_matches`."""
    # Tier 2: distinctive-token containment. The matched-token floor doubles
    # as the precision guard and the divide-by-zero guard — a candidate with
    # fewer than `_MIN_CONTAINMENT_TOKENS` content tokens can never clear it.
    sentence_tokens = _content_token_set(sentence)
    matched = sentence_tokens & reply_tokens
    pairs = sum(ord(token[0]) >= _UNSPACED_FROM for token in matched)
    if len(matched) - pairs / 2 < _MIN_CONTAINMENT_TOKENS:
        return False
    return len(matched) / len(sentence_tokens) >= _MIN_CONTAINMENT
