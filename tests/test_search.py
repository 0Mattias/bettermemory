"""Tests for search.py and its parts — keyword scoring and recency boost
(search_bm25.py)."""

from __future__ import annotations

import random
import unicodedata
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory._response import ResponseBuilder
from bettermemory.models import Confidence, Memory, MemoryHit, Source, generate_ulid
from bettermemory.search import (
    SearchMode,
    find_similar,
    score_memory,
    search,
    tokenize,
)


def _memory(
    body: str,
    scopes: list[str] = ["tools"],
    *,
    created: datetime | None = None,
    confidence: Confidence = Confidence.MEDIUM,
) -> Memory:
    now = created or datetime.now(timezone.utc)
    return Memory(
        id=generate_ulid(),
        created=now,
        updated=now,
        scopes=scopes,
        confidence=confidence,
        source=Source.EXPLICIT,
        body=body,
    )


def test_tokenize_basic() -> None:
    assert tokenize("Hello, World! 123") == ["hello", "world", "123"]
    assert tokenize("python-frontmatter") == ["python-frontmatter"]


def test_tokenize_preserves_unicode_letters() -> None:
    """Non-ASCII letters must survive tokenization — as whole tokens,
    now accent-folded. The pre-audit `[a-z0-9]`-anchored regex silently
    dropped accented characters because `.lower()` produced them but the
    character class didn't accept them — `Niño` came out as ['ni', 'o'].
    `\\w` keeps the word whole; diacritic folding then maps it to the
    same form the FTS5 unicode61 index already matches ('niño' and
    'nino' are one token), so the prefilter and the Python rankers
    agree. Pin the regression so a future "tighten the token regex"
    change can't quietly re-break it."""
    assert tokenize("Niño café") == ["nino", "caf"]
    assert tokenize("Mañana 2026 Zürich") == ["manana", "2026", "zurich"]
    # Mixed ASCII + non-ASCII inside one kebab token also stays whole.
    assert tokenize("café-bar") == ["caf-bar"]


def test_unicode_query_finds_unicode_body() -> None:
    """End-to-end version of the tokenize check: a user storing a
    memory in their native language can still surface it by query."""
    a = _memory("café del puerto opens at six")
    b = _memory("airport monorail timetable changes")
    hits = search([a, b], "café")
    assert hits and hits[0].id == a.id


def test_accent_insensitive_search_bidirectional() -> None:
    """The FTS5 unicode61 index matches accent-insensitively; the Python
    rankers must share that notion of equality or indexed candidates get
    silently dropped (prefilter says 'match', ranker scores 0). Users type
    the ASCII spelling ('zurich') against correctly-accented bodies — and
    occasionally the reverse — so pin both directions."""
    a = _memory("Conference travel: staying in Zürich near Hauptbahnhof")
    hits = search([a], "zurich")
    assert hits and hits[0].id == a.id
    b = _memory("zurich trip notes for the conference")
    hits = search([b], "Zürich")
    assert hits and hits[0].id == b.id


def test_tokenize_handles_nfd_combining_marks() -> None:
    """NFD-normalized text (what macOS apps and PDF copies produce) must
    tokenize the same as the precomposed form. Python's `\\w` excludes
    combining marks (category Mn), so before the fold NFD 'Tjörn' SPLIT
    at the mark into ['tjo', 'rn'] — same failure class attribution.py's
    `_normalize` already fixed with NFC-first normalization. Construct
    the decomposed form explicitly, mirroring test_attribution."""
    nfd = unicodedata.normalize("NFD", "Tjörn")
    assert tokenize(nfd) == ["tjorn"]
    assert tokenize(nfd) == tokenize("Tjörn")


def test_nfc_query_finds_nfd_body() -> None:
    """A query typed normally (NFC) must hit a body saved in decomposed
    form — previously a single-word query for the place name returned
    zero hits in every Python ranker."""
    body = "Sommarstugan ligger på Tjörn; nyckeln hänger hos grannen Görel."
    a = _memory(unicodedata.normalize("NFD", body))
    hits = search([a], "Tjörn")
    assert hits and hits[0].id == a.id


def test_tokenize_nfkc_folds_width_variants() -> None:
    """Width variants are one text: fullwidth Latin/digits are what
    Japanese IMEs emit around CJK ('ＧＰＵ', '２０２６'), halfwidth
    katakana ('ｻｰﾊﾞｰ') is legacy-width output. The NFD-only fold never
    touched compatibility characters, so both classes missed their
    ASCII/fullwidth spellings in BOTH directions — and the halfwidth
    voiced-sound mark U+FF9E, outside `_UNSEGMENTED_RE`'s ranges,
    stranded as a junk token. NFKC ahead of the case/diacritic folds
    lands every spelling on one key."""
    assert tokenize("ＧＰＵ") == tokenize("GPU") == ["gpu"]
    assert tokenize("２０２６") == tokenize("2026") == ["2026"]
    # The halfwidth fold runs BEFORE bigram segmentation, and the
    # composed dakuten (ﾊ + U+FF9E -> バ) is then stripped by the NFD
    # fold exactly like fullwidth バ's — no stray 'ﾞ' token.
    assert tokenize("ｻｰﾊﾞｰ") == tokenize("サーバー") == ["サー", "ーハ", "ハー"]
    # Documented NFKC side effects, symmetric on query and index side:
    # superscripts and ligatures fold to their compatibility forms.
    assert tokenize("m²") == tokenize("m2") == ["m2"]
    assert tokenize("ﬁle") == tokenize("file") == ["fil"]


def test_width_variant_query_finds_body_bidirectional() -> None:
    """End-to-end: an IME-fullwidth query must hit the ASCII body and an
    ASCII query the fullwidth body — previously zero hits in every
    ranker, and the v4 FTS index (which stores tokenize output via
    `fts_index_text`) missed identically."""
    ascii_body = _memory("GPU upgrade planned for 2026")
    for query in ("ＧＰＵ", "２０２６"):
        hits = search([ascii_body], query)
        assert hits and hits[0].id == ascii_body.id, query
    fullwidth_body = _memory("ＧＰＵは２０２６年に交換予定")
    hits = search([fullwidth_body], "gpu 2026")
    assert hits and hits[0].id == fullwidth_body.id
    assert hits[0].relevance == "high"


def test_halfwidth_katakana_query_meets_fullwidth_body() -> None:
    """ｻｰﾊﾞｰ (halfwidth) and サーバー (fullwidth) are one word; pin both
    directions plus MATCH-builder parity so the FTS prefilter can't
    disagree with the rankers."""
    from bettermemory.search import fts_match_query

    full = _memory("サーバーは自宅ラックにある")
    hits = search([full], "ｻｰﾊﾞｰ")
    assert hits and hits[0].id == full.id
    half = _memory("ｻｰﾊﾞｰは自宅ラックにある")
    hits = search([half], "サーバー")
    assert hits and hits[0].id == half.id
    assert fts_match_query("ｻｰﾊﾞｰ") == fts_match_query("サーバー")


def test_tokenize_strips_contraction_fragments() -> None:
    """Possessive/contraction suffixes leave orphan fragments ('s', 't')
    that survive stopword stripping, deflate the coverage denominator,
    and show up in match_terms. The suffix strip fires for both the
    straight and the curly (macOS) apostrophe — pin the parity."""
    assert tokenize("What's the SSH port?") == ["what", "the", "ssh", "port"]
    assert tokenize("What’s the SSH port?") == ["what", "the", "ssh", "port"]
    assert tokenize("don't") == ["don"]
    assert tokenize("I'm") == ["i"]
    # The strip is anchored to the apostrophe: standalone tokens that
    # happen to spell a contraction suffix are untouched.
    assert tokenize("the re module") == ["the", "re", "modul"]


def test_contraction_query_relevance_high_for_full_answer() -> None:
    """Both bodies fully answer the real query terms (ssh, port), so both
    must label 'high' with only real terms in match_terms — previously
    the apostrophe-free body landed at 'medium' (the phantom 's' counted
    in the denominator) while the possessive-bearing body flipped back
    to 'high' with 's' reported as a matched term."""
    plain = _memory("SSH port is 2222 on the NAS")
    possessive = _memory("The NAS's SSH port is 2222")
    for m in (plain, possessive):
        hits = search([m], "What's the SSH port?")
        assert hits and hits[0].relevance == "high"
        assert sorted(hits[0].match_terms) == ["port", "ssh"]


def test_joined_query_token_matches_spaced_body() -> None:
    """A hyphenated query token should match the prose spelling of the
    same identifier: 'claude-code' against a body saying 'Claude Code'.
    The conjunctive fallback requires ALL components to hit, so the
    documented precision guard (test_kebab_query_does_not_match_
    unrelated_component_body) still holds."""
    a = _memory("Claude Code hooks run before every tool call")
    hits = search([a], "claude-code")
    assert hits and hits[0].id == a.id
    assert "claud-cod" in hits[0].match_terms


def test_separator_variant_query_matches_body() -> None:
    """'docker_compose' and 'docker-compose' are the same identifier;
    tokenize canonicalizes '_' to '-' on both sides so neither spelling
    misses the other."""
    a = _memory("Use docker-compose v2 syntax everywhere")
    hits = search([a], "docker_compose")
    assert hits and hits[0].id == a.id
    b = _memory("Use docker_compose v2 syntax everywhere")
    hits = search([b], "docker-compose")
    assert hits and hits[0].id == b.id


def test_tokenize_keeps_dotted_version_whole() -> None:
    """Dotted numeric literals are first-class memory content ('Postgres
    16.3') — splitting them on '.' turned the version into free-floating
    digit tokens that matched any enumeration digit."""
    assert tokenize("postgres 16.3 upgrade") == ["postgr", "16.3", "upgrad"]
    assert tokenize("python 3.12.1") == ["python", "3.12.1"]


def test_version_query_does_not_match_bare_digit_body() -> None:
    """The query token '16.3' must not be satisfied by a stray
    enumeration digit — previously 'Backups run 3 times daily' surfaced
    on match_terms=['3'] for a version-pinned query."""
    unrel = _memory("Backups run 3 times daily on the NAS via restic.")
    assert search([unrel], "postgres 16.3 upgrade") == []


def test_version_component_query_still_matches_dotted_body() -> None:
    """Index-side expansion emits the '.'-split components (mirroring the
    kebab asymmetry), so a coarser 'postgres 16' query still hits a body
    that pins '16.3'."""
    right = _memory("Upgraded homelab Postgres to 16.3; pgvector needs a rebuild.")
    hits = search([right], "postgres 16")
    assert hits and hits[0].id == right.id
    assert hits[0].relevance == "high"


def test_dotted_version_ranking_repro() -> None:
    """Three-memory repro from the audit: the enumeration-digit memory no
    longer earns 'high' on the strength of a bare '3', and the unrelated
    digit-bearing memory does not surface at all. The genuinely version-
    pinned memory matches via the whole '16.3' token."""
    right = _memory("Upgraded homelab Postgres to 16.3; pgvector needs a rebuild.")
    wrong = _memory("Step 3: upgrade postgres extensions before flashing the OS.")
    unrel = _memory("Backups run 3 times daily on the NAS via restic.")
    hits = search([right, wrong, unrel], "postgres 16.3 upgrade")
    by_id = {h.id: h for h in hits}
    assert unrel.id not in by_id
    assert by_id[wrong.id].relevance != "high"
    assert "3" not in by_id[wrong.id].match_terms
    assert "16.3" in by_id[right.id].match_terms


def test_dotted_query_token_matches_finer_version_body() -> None:
    """Round-88 audit repro: query 'python 3.12' against a body pinning
    'Python 3.12.1'. The body expands its dotted token to bare
    components but never emits '3.12' itself, and `_kebab_parts` gave
    dotted query tokens no split, so '3.12' contributed nothing and a
    fresher unrelated 'python scripts' memory outranked the version doc
    in keyword AND default hybrid mode. The dotted conjunctive fallback
    (ALL components must hit) restores the match without reviving the
    stray-digit false positive
    (test_version_query_does_not_match_bare_digit_body)."""
    now = datetime.now(timezone.utc)
    version_doc = _memory(
        "Python 3.12.1 is the pinned interpreter for the data pipeline.",
        created=now - timedelta(days=20),
    )
    unrelated = _memory(
        "Keeps python scripts for one-off data fixes in ~/bin.",
        created=now - timedelta(days=1),
    )
    modes: tuple[SearchMode, ...] = ("keyword", "hybrid")
    for mode in modes:
        hits = search([version_doc, unrelated], "python 3.12", mode=mode, now=now)
        assert hits and hits[0].id == version_doc.id, f"inversion in mode={mode}"
        assert "3.12" in hits[0].match_terms


def test_tokenize_symbol_identifier_aliases() -> None:
    """Symbol-bearing tech names must not collapse to a bare letter:
    'C++' -> 'c' made C/C++/C#/Objective-C mutually indistinguishable and
    matched list-enumeration bodies ('a. ..., b. ..., c. ...'). The fixed
    alias allowlist normalizes them symmetrically on both sides."""
    assert tokenize("C++ style guide") == ["cpp", "styl", "guid"]
    assert tokenize("C++20 modules") == ["cpp", "20", "modul"]
    assert tokenize("C# and F# on .NET") == ["csharp", "and", "fsharp", "on", "dotnet"]
    # Word-ish boundaries: 'asp.net' is not the standalone '.NET' name.
    assert tokenize("asp.net") == ["asp", "net"]


def test_cpp_query_does_not_match_list_enumeration_body() -> None:
    """A C++ query must not hit a body via the list label 'c.' — the
    degraded bare-letter token was reported in match_terms as a real
    matched term."""
    listc = _memory("Release plan: a. tag, b. build, c. style-check the log.")
    assert search([listc], "C++") == []
    hits = search([listc], "C++ style guide")
    for h in hits:
        assert "c" not in h.match_terms


def test_cpp_query_matches_cpp_body() -> None:
    """The aliased token still matches real C++ content, including the
    versioned spelling ('C++20' tokenizes as ['cpp', '20'])."""
    cpp = _memory("Prefers C++20 modules over header-only libs in the renderer.")
    hits = search([cpp], "C++ style guide")
    assert hits and hits[0].id == cpp.id
    assert "cpp" in hits[0].match_terms


def test_tokenize_strips_suspended_hyphen() -> None:
    """Suspended hyphenation ('pre- and post-deploy') used to leave the
    query token 'pre-', which could never match anything (queries are not
    kebab-expanded) yet still counted in the coverage denominator.
    ('deploy' spells 'deploi' since the final-y key normalisation.)"""
    assert tokenize("pre- and post-deploy") == ["pre", "and", "post-deploi"]


def test_suspended_hyphenation_query_full_coverage() -> None:
    """End-to-end: the perfect-match body covers all three meaningful
    query concepts (pre, post-deploy, hooks) -> 'high', not the 'medium'
    the dead 'pre-' token used to force."""
    a = _memory("Run DB migrations in the pre-deploy hooks; then post-deploy hooks.")
    hits = search([a], "pre- and post-deploy hooks")
    assert hits and hits[0].relevance == "high"


def test_search_tiebreaker_is_deterministic_on_equal_score_and_created() -> None:
    """Two memories with identical score AND identical `created`
    timestamp must still sort deterministically. Without `id` in the
    tiebreaker the order silently depended on `load_all` iteration —
    fine in practice today, fragile under clock-mocked tests and
    microsecond-tied writes. ULID-shaped ids sort lexically by time,
    so the final discriminator also gives "newer wins" semantics.
    Sort the same input twice in independent search() calls to lock
    the output ordering in."""
    same_time = datetime(2026, 1, 1, 12, 0, 0, tzinfo=timezone.utc)
    a = _memory("alpha beta gamma", created=same_time)
    b = _memory("alpha beta gamma", created=same_time)
    # Force `id` ordering: lower id sorts first under the desc sort,
    # so the higher id should top the result list every call.
    higher, lower = sorted([a, b], key=lambda m: m.id, reverse=True)
    hits1 = search([a, b], "alpha beta gamma")
    hits2 = search([b, a], "alpha beta gamma")
    assert hits1[0].id == hits2[0].id == higher.id
    assert hits1[1].id == hits2[1].id == lower.id


def test_exact_match_outranks_partial() -> None:
    a = _memory("python python python list comprehension")
    b = _memory("kubernetes networking notes")

    hits = search([a, b], "python list")
    assert hits[0].id == a.id


def test_scope_filter_excludes_non_matching() -> None:
    a = _memory("home lab routing", scopes=["infrastructure"])
    b = _memory("python tutorial style", scopes=["learning-style"])

    hits = search([a, b], "tutorial", scopes=["infrastructure"])
    # 'tutorial' is in b, but b doesn't have the 'infrastructure' scope.
    assert hits == []


def test_disabled_scope_excluded() -> None:
    a = _memory("python comprehension", scopes=["tools"])
    b = _memory("python comprehension", scopes=["projects:foo"])

    hits = search(
        [a, b],
        "python",
        excluded_scopes={"projects:foo"},
    )
    ids = [h.id for h in hits]
    assert a.id in ids
    assert b.id not in ids


def test_recency_boost_breaks_ties() -> None:
    now = datetime.now(timezone.utc)
    old = _memory("identical body words here", created=now - timedelta(days=180))
    new = _memory("identical body words here", created=now - timedelta(days=1))

    hits = search([old, new], "identical body", now=now)
    assert hits[0].id == new.id
    assert hits[0].score >= hits[1].score


def test_recency_boost_uses_updated_when_newer() -> None:
    """A memory edited recently outranks an older memory with the same body,
    even if its `created` is the older one. Without this, memory_update would
    leave a refined fact buried under recency boost it should be earning.
    """
    now = datetime.now(timezone.utc)
    long_ago = now - timedelta(days=365)

    edited = Memory(
        id=generate_ulid(),
        created=long_ago,
        updated=now - timedelta(days=1),  # edited yesterday
        scopes=["tools"],
        confidence=Confidence.MEDIUM,
        source=Source.EXPLICIT,
        body="identical body words here",
    )
    stale = Memory(
        id=generate_ulid(),
        created=now - timedelta(days=30),  # newer creation
        updated=now - timedelta(days=30),  # never edited
        scopes=["tools"],
        confidence=Confidence.MEDIUM,
        source=Source.EXPLICIT,
        body="identical body words here",
    )

    hits = search([edited, stale], "identical body", now=now)
    assert hits[0].id == edited.id
    assert hits[0].score > hits[1].score


def test_hit_includes_updated_timestamp() -> None:
    a = _memory("python list comprehension")
    hits = search([a], "python")
    assert hits[0].updated == a.updated


def test_hit_includes_category() -> None:
    """Regression for commit 88120ab: `MemoryHit.category` is
    propagated from the source memory. Negative-results suppression
    and the response builder both branch on category, so a hit
    without it falls through to the default and misclassifies the
    memory."""
    from bettermemory.models import Category

    a = _memory("durable infrastructure note about postgres")
    # Construct with an explicit non-default category so the test
    # catches both the "category dropped" and "category defaulted"
    # failure modes.
    a = a.model_copy(update={"category": Category.AMBIENT})
    hits = search([a], "postgres")
    assert hits, "expected at least one hit for the matching token"
    assert hits[0].category == Category.AMBIENT, (
        f"MemoryHit.category dropped or defaulted; got {hits[0].category!r}"
    )


def test_hit_includes_default_fact_category() -> None:
    """When the source memory has `category=None` (legacy memories
    written before the field existed), the hit's category should
    surface as None — NOT silently default to FACT. The
    response/scoring code can apply a default; the search layer
    should preserve the input shape."""
    a = _memory("legacy note")
    assert a.category is None
    hits = search([a], "legacy")
    assert hits, "expected at least one hit"
    assert hits[0].category is None, (
        f"hit.category should preserve None for legacy memories; "
        f"got {hits[0].category!r}"
    )


def test_empty_query_returns_empty_list() -> None:
    a = _memory("anything")
    assert search([a], "") == []
    assert search([a], "   ") == []


def test_no_hits_is_empty_not_error() -> None:
    a = _memory("kubernetes networking")
    assert search([a], "totally unrelated") == []


def test_max_results_caps_output() -> None:
    memories = [_memory(f"python notes {i}") for i in range(10)]
    hits = search(memories, "python", max_results=3)
    assert len(hits) == 3


def test_scope_match_contributes_to_score() -> None:
    # 'projects' as a scope should match 'projects' as a query token.
    a = _memory("body without the keyword", scopes=["projects:alpha"])
    b = _memory("body without the keyword", scopes=["tools"])

    hits = search([a, b], "projects")
    assert any(h.id == a.id for h in hits)
    # b shouldn't surface — its scope tokens don't match.
    assert not any(h.id == b.id for h in hits)


def test_snippet_truncated_to_200_chars() -> None:
    long = "python " * 200
    a = _memory(long.strip())
    hits = search([a], "python")
    assert len(hits[0].snippet) <= 203  # 200 + "..."


def test_snippet_does_not_cut_mid_word() -> None:
    """Truncation should land on a word boundary so the trailing token isn't
    sliced — previously a snippet could end with `...config --global user`
    when the full body said `user.name`.
    """
    from bettermemory.models import snippet_for

    text = "x" * 50 + " word " + "y" * 200
    snippet = snippet_for(text, max_chars=80)
    assert snippet.endswith("...")
    # The body of the snippet (sans ellipsis) should not end in a half word —
    # i.e. it should end at a space-separated token, not slice through `yyy...`.
    head = snippet[:-3].rstrip()
    assert head.endswith("word") or head.endswith("x" * 50)


# ---------------------------------------------------------------------------
# Query-biased snippets — `search._query_biased_snippet`
#
# A search hit's snippet used to be a blind head-of-body truncation, so a
# memory whose match sat at character 4,000 showed the caller 200 characters
# of an unrelated opening paragraph: the snippet answered "what does this
# memory start with" rather than "why did this memory come back". These pin
# the window that replaced it, and — just as load-bearing — the four cases
# that still delegate to plain `snippet_for`.
# ---------------------------------------------------------------------------


def _long_body(prefix: str, sentence: str, *, tail_filler: int = 30) -> str:
    """A body with `sentence` buried past the head window.

    The filler is a repeated word so the only anchor for a query drawn
    from `sentence` is the sentence itself — an accidental second match
    would make a windowing failure look like a success.
    """
    return prefix + "filler " * 40 + sentence + " " + ("filler " * tail_filler).strip()


def test_snippet_windows_on_the_matched_term_mid_body() -> None:
    """The acceptance criterion: a match far past the head window is what
    the caller is shown, not the body's opening."""
    sentence = "The staging database password rotates every 90 days."
    body = "Kickoff notes. " + "filler " * 560 + sentence + " " + "filler " * 30
    assert body.index(sentence) > 3900  # the match really is deep in the body

    hits = search([_memory(body)], "staging database")

    snippet = hits[0].snippet
    assert snippet.startswith("...")  # the window opened mid-body
    assert sentence in snippet
    assert len(snippet) <= 203


def test_snippet_head_window_is_byte_identical_to_snippet_for() -> None:
    """A hit whose match is already inside the head window must come back
    byte-for-byte as before — the fallback DELEGATES to `snippet_for`
    rather than re-deriving its truncation, so the two cannot drift."""
    from bettermemory.models import snippet_for

    body = ("python " * 200).strip()

    hits = search([_memory(body)], "python")

    assert hits[0].snippet == snippet_for(body)
    assert not hits[0].snippet.startswith("...")


def test_snippet_short_body_returned_whole() -> None:
    """Bodies inside the budget are returned whole, and the anchor scan is
    never paid for them — the early return that makes that true is also
    what keeps `test_search_tokenizes_each_candidate_once` green."""
    body = "The staging database password rotates every 90 days."
    assert len(body) <= 200

    hits = search([_memory(body)], "database")

    assert hits[0].snippet == body


def test_snippet_falls_back_to_head_when_match_is_scope_only() -> None:
    """A scope-only match populates `match_terms` while the body contains
    no occurrence at all. There is nothing to window on, so the hit keeps
    head-of-body rather than anchoring on some unrelated token."""
    from bettermemory.models import snippet_for

    body = "Kickoff notes " + "filler " * 60
    a = _memory(body, scopes=["projects:zephyr"])
    assert "zephyr" not in body

    hits = search([a], "zephyr")

    assert hits[0].match_terms == ["zephyr"]
    assert hits[0].snippet == snippet_for(body)


def test_snippet_falls_back_to_head_in_browse_mode() -> None:
    """Browse mode builds hits with `matched=[]` — there is no query to
    bias toward, so the snippet must stay head-of-body."""
    from bettermemory.models import snippet_for

    body = _long_body("Kickoff notes. ", "The staging database rotates.")

    hits = search([_memory(body)], "", allow_empty_query=True)

    assert hits[0].snippet == snippet_for(body)
    assert not hits[0].snippet.startswith("...")


def test_snippet_total_length_bounded_with_leading_ellipsis() -> None:
    """The <=203 budget survives a window carrying BOTH ellipses, because
    the leading one is charged AGAINST the 200-char content budget rather
    than added on top: 3 + 197 + 3 == 203, the same bound a head-anchored
    snippet has always had."""
    body = (
        "One python mention. "
        + "filler " * 60
        + "python python python in the runner config "
        + "filler " * 40
    )

    snippet = search([_memory(body)], "python")[0].snippet

    assert snippet.startswith("...")
    # Two return shapes: a window that ran out of body carries no trailing
    # ellipsis, so stripping a fixed six characters would eat real content.
    core = snippet[3:-3] if snippet.endswith("...") else snippet[3:]
    assert len(core) <= 197
    assert len(snippet) <= 203


def test_snippet_window_opens_on_a_token_boundary() -> None:
    """`_truncate_at_word` only ever guarded the TRAILING edge. A mid-body
    window has a leading edge too, and opening it mid-word produces exactly
    the plausible-but-wrong fragment the trailing guard exists to prevent —
    `...ller PostgreSQL` reads as a real word.

    Asserted on the character BEFORE the window in the body rather than on
    the window's first "word". An unsnapped start lands on whitespace about
    as often as it lands inside a word, and `snippet[3:].split(" ")[0]`
    reads whitespace as `""` — which `body.startswith` accepts
    unconditionally. That shape stayed green with the snap deleted while
    90% of windows opened inside a word.
    """
    # Numbered filler so the window's text occurs exactly once: with
    # repeated filler a mid-word window can re-match at some other,
    # innocently-preceded offset and the check passes on the wrong slice.
    filler = " ".join(f"word{i:03d}" for i in range(60))
    body = f"Alpha beta gamma. {filler} PostgreSQL replication lag spiked."

    snippet = search([_memory(body)], "replication")[0].snippet

    assert snippet.startswith("...")
    core = snippet[3:-3] if snippet.endswith("...") else snippet[3:]
    assert body.count(core) == 1
    opened_at = body.index(core)
    assert opened_at > 0
    assert body[opened_at].isalnum(), f"window opens on filler: {core[:20]!r}"
    assert not (body[opened_at - 1].isalnum() or body[opened_at - 1] == "_"), (
        f"window opened mid-word: ...{body[opened_at - 6 : opened_at + 14]!r}"
    )


def test_snippet_head_window_survives_a_non_word_body_opening() -> None:
    """The head shortcut is what a markdown-shaped body depends on. Its
    first `_TOKEN_RE` token does NOT start at offset 0 — `## `, `- `, a
    parenthesised date — so without the shortcut the snap opens the window
    a few characters in and renders `...Deploy runbook` where the body says
    `## Deploy runbook`: content silently dropped, plus a leading ellipsis
    promising elided text that never existed.

    The byte-identity test above cannot see this. Its `"python " * 200`
    fixture has a token at offset 0, so snapping is a no-op there and the
    shortcut can be deleted with the whole suite still green.
    """
    from bettermemory.models import snippet_for

    for opening in ("## Deploy runbook\n\n", "- ", "(2026-07) ", "* "):
        body = opening + "The vaultwarden secret rotates monthly. " + "filler " * 60
        assert not body[0].isalnum()

        snippet = search([_memory(body)], "vaultwarden")[0].snippet

        assert snippet == snippet_for(body), opening
        assert not snippet.startswith("...")


def test_snippet_window_offsets_are_against_the_stripped_body() -> None:
    """Every offset the scan produces is measured against `body.strip()`,
    and the window is cut from that same string. Scanning the raw body
    instead shifts the window right by exactly the leading whitespace — a
    silent off-by-N that surfaces only on bodies opening with a blank line,
    which is what a pasted transcript or a fenced block looks like."""
    filler = " ".join(f"word{i:03d}" for i in range(40))
    body = f"\n\n   Kickoff notes. {filler} vaultwarden rotates monthly."

    snippet = search([_memory(body)], "vaultwarden")[0].snippet

    assert snippet.startswith("...")
    core = snippet[3:]
    text = body.strip()
    assert text.count(core) == 1
    opened_at = text.index(core)
    assert not text[opened_at - 1].isalnum(), (
        f"window shifted by the stripped prefix: {core[:20]!r}"
    )


def test_snippet_scan_stops_at_the_cap() -> None:
    """`_SNIPPET_SCAN_CHARS` bounds the walk, so a pathological body
    degrades to head-of-body rather than to a stall. Pinned as a BOUNDARY —
    the near-miss body below still windows — because "very long bodies give
    up" would also pass with no cap at all, just slowly."""
    import bettermemory.search as search_module

    from bettermemory.models import snippet_for

    lead_in = "Kickoff notes. " + "filler " * 1500
    assert len(lead_in) > search_module._SNIPPET_SCAN_CHARS
    past_cap = lead_in + "vaultwarden rotates monthly."

    snippet = search([_memory(past_cap)], "vaultwarden")[0].snippet

    assert snippet == snippet_for(past_cap)
    assert not snippet.startswith("...")

    near = "Kickoff notes. " + "filler " * 1100 + "vaultwarden rotates monthly."
    assert len(near) < search_module._SNIPPET_SCAN_CHARS
    assert search([_memory(near)], "vaultwarden")[0].snippet.startswith("...")


def test_snippet_anchors_on_kebab_components() -> None:
    """Query -> index kebab direction. The scorers' conjunctive fallback
    marks `claude-code` matched when the body spells it `Claude Code`, and
    no raw body token there normalises to the compound — only its parts
    do, which is what the second anchor tier is for."""
    body = _long_body("Intro. ", "We standardised on Claude Code for the agent loop.")

    snippet = search([_memory(body)], "claude-code")[0].snippet

    assert "Claude Code" in snippet


def test_a_literal_compound_is_never_dragged_off_to_its_parts() -> None:
    """Tier 2 is consulted ONLY when tier 1 found nothing. Collapsing the
    two — `sorted(primary + secondary)` — lets a dense cluster of bare parts
    outvote the single place the body actually spells the compound, undoing
    the precision guard `_expand_kebab`'s one-directional widening exists to
    protect: `python-frontmatter` would anchor on any bare `python`.

    The kebab test above cannot see this. Its body has no literal compound,
    so there is no tier-1 anchor for a merged ranking to lose.
    """
    body = (
        "Intro paragraph. "
        + "filler " * 20
        + "We standardised on claude-code as the runner. "
        + "filler " * 40
        + "code code code code code review code owners code freeze code "
        + "filler " * 20
    )

    snippet = search([_memory(body)], "claude-code")[0].snippet

    assert "claude-code as the runner" in snippet
    assert "code owners" not in snippet


def test_snippet_anchors_on_symbol_aliased_term() -> None:
    """`C++` aliases to `cpp` on the TEXT, before `_TOKEN_RE` runs, so the
    raw body token at that offset is a bare `C` that no per-token
    normalisation can turn back into `cpp`. Without the reverse pass over
    `_ALIAS_ANCHOR_PATTERNS` this hit silently reverts to head-of-body."""
    body = _long_body("Intro. ", "The hot path is still C++ under the hood.")

    hit = search([_memory(body)], "C++")[0]

    assert hit.match_terms == ["cpp"]
    assert "C++ under the hood" in hit.snippet


def test_snippet_anchors_on_stemmed_plural() -> None:
    """Raw body tokens are re-run through the whole tokenizer, not compared
    by surface form: `policies` and `policy` only meet as `polici`."""
    body = _long_body("Intro. ", "Retention policy is 30 days for build logs.")

    snippet = search([_memory(body)], "policies")[0].snippet

    assert "Retention policy" in snippet


def test_snippet_anchors_on_snake_case_spelling() -> None:
    """`_` -> `-` canonicalisation is token-internal, so per-token
    normalisation reproduces it and a kebab query anchors on a snake_case
    body. Asserted on the BODY substring — the shared token is the stem
    `docker-compos`, which appears in neither spelling."""
    body = _long_body("Intro. ", "Edited docker_compose.yml on helios.")

    snippet = search([_memory(body)], "docker-compose")[0].snippet

    assert "docker_compose.yml" in snippet


def test_snippet_prefers_the_densest_cluster() -> None:
    """Window selection is by coverage, not by first occurrence: a lone
    early mention loses to the cluster that explains the hit. The lone
    mention here sits at offset 4, INSIDE the head window, so this also
    pins that density outranks the head shortcut."""
    body = (
        "One python mention. "
        + "filler " * 60
        + "python python python in the runner config "
        + "filler " * 40
    )

    snippet = search([_memory(body)], "python")[0].snippet

    assert "python python python in the runner config" in snippet
    assert "One python mention" not in snippet


def test_snippet_density_counts_only_anchors_the_window_reaches() -> None:
    """The window opens `_SNIPPET_LEAD_CHARS` BEFORE its anchor, so it
    reaches `budget - lead` past it, not `budget`. Counting against the
    wrong span makes the ranking promise occurrences the rendered window
    never gets to — and on a tie the over-counted early cluster wins,
    which is the worst case: the caller is shown the pair that does NOT
    fit while the pair that does is discarded.

    Anchors sit at 300, 470, 700 and 800. Against the true reach (157)
    only the 700/800 pair is co-visible. Against the budget (197) the
    300/470 pair scores the same 2 and, being earlier, wins the tie —
    yet a window opened at 300 ends around 457 and never reaches 470.
    """

    def pad(n: int) -> str:
        """`n` characters of filler that can never anchor, with clean
        token boundaries at both ends so the offsets below are exact."""
        whole, rest = divmod(n, len("filler "))
        return " " * rest + "filler " * whole

    body = (
        "Kickoff notes."
        + pad(286)
        + "beacon alpha"
        + pad(158)
        + "beacon bravo"
        + pad(218)
        + "beacon charlie"
        + pad(86)
        + "beacon delta"
        + pad(120)
    ).strip()
    assert [i for i in range(len(body)) if body.startswith("beacon", i)] == [
        300,
        470,
        700,
        800,
    ]

    snippet = search([_memory(body)], "beacon")[0].snippet

    assert "charlie" in snippet and "delta" in snippet
    assert "alpha" not in snippet and "bravo" not in snippet


def test_snippet_anchors_on_cjk_run() -> None:
    """Non-ASCII bodies go down `_tokenize_impl`'s slow path, where a raw
    token is bigram-segmented; `_expand_kebab` re-emits each bigram's two
    characters, so a single-char query still anchors. Sentence punctuation
    is what makes this addressable — an unbroken run is ONE raw token, so
    the only offset available for it is the whole run's start."""
    body = "序文。" + "詰め物の段落です。" * 30 + "東京オフィスは移転する。"
    assert body.index("東京") > 200

    snippet = search([_memory(body)], "東京")[0].snippet

    assert snippet.startswith("...")
    assert "東京オフィスは移転する" in snippet


def test_snippet_scan_tokenize_cost_is_bounded(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The scan's price, measured rather than assumed. Cold, windowing
    costs one `_tokenize_impl` call per DISTINCT raw body token, the
    surfaces of a raw token being interned across scans
    (`_token_surfaces`) — bounded because it is paid per emitted hit (at
    most `max_results`, after the trim), never per candidate. Warm, the
    body's scan is memoised (`_snippet_tokens`) and costs nothing. Pinning
    the numbers is what stops that cost drifting silently:
    `test_search_tokenizes_each_candidate_once` cannot see it, because its
    fixture bodies are 46 characters and exit at the short-body return
    before the scan."""
    import bettermemory.search as search_module
    import bettermemory.search_lexicon as search_lexicon

    now = datetime(2026, 7, 1, tzinfo=timezone.utc)
    body = (
        "Kickoff notes. "
        + "filler " * 100
        + "The staging database password rotates every 90 days. "
        + "filler " * 20
    )
    assert len(body) > 200  # must actually reach the scan
    raw_tokens = search_module._TOKEN_RE.findall(body.strip())
    assert len(raw_tokens) == 130

    calls = {"n": 0}
    real_impl = search_module._tokenize_impl

    def counting(text: str, *, stem: bool) -> list[str]:
        calls["n"] += 1
        return real_impl(text, stem=stem)

    monkeypatch.setattr(search_lexicon, "_tokenize_impl", counting)
    # The count is the cold one; an earlier search in this process may
    # have cached the body (`_memory_tokens`) and its scan.
    search_module.clear_token_cache()
    search_module.clear_snippet_caches()
    hits = search([_memory(body, created=now)], "staging database", now=now)

    assert hits[0].snippet.startswith("...")  # the scan really ran
    # 2 for the query, whose other spellings are read from its words as they
    # were typed, + 1 body + 1 scope for the ranking (the property
    # `test_search_tokenizes_each_candidate_once` pins), then exactly one
    # call per distinct raw token of the single emitted hit's body.
    assert len(set(raw_tokens)) == 11
    assert calls["n"] == 4 + len(set(raw_tokens))

    # Warm, only the query is tokenized: the ranking reads the token cache
    # and the window reads the memoised scan.
    calls["n"] = 0
    again = search([_memory(body, created=now)], "staging database", now=now)
    assert again[0].snippet == hits[0].snippet
    assert calls["n"] == 2

    # The `not matched` half of the early return is a COST guard, not a
    # correctness one: without it a browse hit still falls through to
    # head-of-body (no matched terms means no anchors), it just pays the
    # whole scan to get there. Measured, because output-only assertions
    # cannot see the difference.
    calls["n"] = 0
    browse = search([_memory(body, created=now)], "", allow_empty_query=True, now=now)
    assert not browse[0].snippet.startswith("...")
    assert calls["n"] == 1


def test_similar_hit_snippet_stays_head_of_body() -> None:
    """Write-time dedup has no query — its "query" is a whole body — so
    `SimilarHit` must keep plain head-of-body truncation. The constraint
    that only ONE call site changed, enforced."""
    from bettermemory.models import snippet_for

    body = _long_body("Kickoff notes. ", "The staging database password rotates.")

    hits = find_similar(body, [_memory(body)])

    assert hits
    assert hits[0].snippet == snippet_for(body)


# ---------------------------------------------------------------------------
# Stopwords
# ---------------------------------------------------------------------------


def test_stopword_only_query_falls_back_to_unstripped_tokens() -> None:
    """A query that stripping EMPTIES falls back to the raw tokens —
    stopword curation must never make a non-empty query unanswerable
    (the first multilingual lists silently zeroed single-word queries
    like 'todo'; this fallback is the guard for the next addition).
    Filler ranking still can't fabricate: a fallback query whose tokens
    appear nowhere stays a miss, and a truly empty query stays empty."""
    a = _memory("the kubernetes networking notes")
    hits = search([a], "what is the")
    assert hits and hits[0].id == a.id
    assert search([a], "how do i") == []
    assert search([a], "") == []


def test_stopword_only_fallback_effective_in_bm25_mode() -> None:
    """The unstripped-token fallback must be effective in every lexical
    mode, not just keyword. BM25 counts TF against the stopword-STRIPPED
    body stream, so pre-fix a fallen-back token could match scopes but
    never a body: search(mode='bm25', 'des') returned [] while keyword
    and hybrid surfaced the DES-cipher memory — silent zero recall for
    exactly the accepted-collision stopword terms ('des', 'aux', 'del',
    ...) whose standalone answerability the stopword-list comment
    delegates to the fallback. mode='bm25' is a validated per-call MCP
    argument AND a legal [behavior] search_mode default, so the
    guarantee has to hold there too."""
    now = datetime(2026, 7, 1, tzinfo=timezone.utc)
    des = _memory(
        "Legacy payment auth still uses the DES cipher, migrate to AES",
        created=now,
    )
    others = [
        _memory("Postgres 16 runs on the homelab box", created=now),
        _memory("Deployment pipeline uses docker-compose", created=now),
    ]
    modes: tuple[SearchMode, ...] = ("keyword", "bm25", "hybrid")
    for mode in modes:
        hits = search([des, *others], "des", mode=mode, now=now)
        assert hits and hits[0].id == des.id, f"zero recall in mode={mode}"
        assert "des" in hits[0].match_terms
    # Filler ranking still can't fabricate: a fallback token appearing
    # in no body (and no scope) stays a miss in bm25 mode too.
    assert search(others, "des", mode="bm25", now=now) == []

    # Precompute-threading parity holds under the flag: search() threads
    # `_MemoryTokens`; the recompute path must agree.
    from bettermemory.search import _memory_tokens, compute_idf, score_memory_bm25

    corpus = [des, *others]
    body_idf, scope_idf, avgdl = compute_idf(corpus)
    plain = score_memory_bm25(
        des,
        ["des"],
        body_idf_map=body_idf,
        scope_idf_map=scope_idf,
        avgdl=avgdl,
        now=now,
        stopword_fallback=True,
    )
    threaded = score_memory_bm25(
        des,
        ["des"],
        body_idf_map=body_idf,
        scope_idf_map=scope_idf,
        avgdl=avgdl,
        now=now,
        tokens=_memory_tokens(des),
        stopword_fallback=True,
    )
    assert plain == threaded
    assert plain[0] > 0


def test_bm25_non_fallback_scoring_unchanged_by_fallback_plumbing() -> None:
    """Threading the fallback signal must be a pure no-op for every query
    stripping does NOT empty: over a mixed corpus (stopword-heavy prose,
    compounds, CJK, scoped bodies) search(mode='bm25') hit scores must
    equal the default-arg `score_memory_bm25` output exactly — i.e. the
    non-fallback path stays byte-identical and `search()` raises the
    flag only when the fallback actually fired."""
    from bettermemory.search import _strip_stopwords, compute_idf, score_memory_bm25

    now = datetime(2026, 7, 1, tzinfo=timezone.utc)
    corpus = [
        _memory(text, scopes, created=now)
        for text, scopes in [
            ("Legacy payment auth still uses the DES cipher", ["tools"]),
            ("docker_compose caches C++ builds for .NET 3.12.1", ["tools"]),
            ("東京オフィスは移転する 2026年に移転", ["projects:tokyo-move"]),
            ("jag vill att den ska fungera på servern", ["projects:demo"]),
            ("der Server wird durch die Firewall blockiert", ["infrastructure"]),
            ("Postgres 16 runs on the homelab box", ["infrastructure"]),
        ]
    ]
    queries = [
        "the des cipher",  # collision stopword stripped, content term kept
        "docker-compose caches",  # compound + conjunctive fallback
        "東京 移転",  # CJK bigrams
        "vad har jag om servern",  # filler-heavy but not emptied
        "demo servern",  # scope hit + body hit
        "postgres homelab",  # plain content
    ]
    body_idf, scope_idf, avgdl = compute_idf(corpus)
    for query in queries:
        query_tokens = _strip_stopwords(tokenize(query))
        assert query_tokens, f"query {query!r} unexpectedly fired the fallback"
        expected: dict[str, float] = {}
        for m in corpus:
            score, _ = score_memory_bm25(
                m,
                query_tokens,
                body_idf_map=body_idf,
                scope_idf_map=scope_idf,
                avgdl=avgdl,
                now=now,
            )
            if score > 0:
                expected[m.id] = round(score, 4)
        hits = search(corpus, query, mode="bm25", now=now, max_results=len(corpus))
        assert {h.id: h.score for h in hits} == expected, query


def test_stopwords_dont_create_phantom_matches() -> None:
    """An off-topic query with one shared stopword shouldn't surface a hit."""
    a = _memory("python list comprehension tips")
    # 'how' / 'to' / 'at' are stopwords, 'bake', 'sourdough', 'bread', 'home'
    # don't appear in `a` — should be no hit.
    assert search([a], "how to bake sourdough bread at home") == []


def test_stopwords_stripped_but_real_terms_still_match() -> None:
    """The content words drive the match; stopwords are silently dropped."""
    a = _memory("python list comprehension tips")
    hits = search([a], "the python tutorial")
    assert len(hits) == 1
    assert hits[0].id == a.id


# ---------------------------------------------------------------------------
# Match terms / relevance label
# ---------------------------------------------------------------------------


def test_hit_includes_match_terms() -> None:
    a = _memory("python list comprehension performance notes")
    hits = search([a], "python performance")
    assert hits[0].match_terms == ["python", "performanc"] or hits[0].match_terms == [
        "performanc",
        "python",
    ]


def test_relevance_high_for_full_coverage() -> None:
    a = _memory("python list comprehension")
    hits = search([a], "python comprehension")
    assert hits[0].relevance == "high"


def test_relevance_medium_for_partial_coverage() -> None:
    # 5 content tokens, only 2 match → coverage 0.4 → "medium".
    a = _memory("python list comprehension")
    hits = search([a], "python comprehension kubernetes networking docker")
    assert hits[0].relevance == "medium"


def test_relevance_low_for_sparse_coverage() -> None:
    # 5 content tokens, only 1 matches → coverage 0.2 → "low".
    a = _memory("python notes")
    hits = search([a], "python kubernetes networking docker terraform")
    assert hits[0].relevance == "low"


def test_retrieval_meta_query_not_labeled_low() -> None:
    """The canonical 'do you remember anything stored about X' retrieval
    phrasing must not deflate an exactly-on-topic memory to 'low' (the
    documented 'probable noise' bucket). 'about'/'anything' are pure
    grammatical filler within word classes the stoplist already covers
    (prepositions, indefinite pronouns); with them stripped the repro
    lands at 2/5 coverage = 'medium'."""
    a = _memory("Prefers a rebase-heavy git workflow with small atomic commits")
    hits = search(
        [a], "do you remember anything stored about the preferred git workflow"
    )
    assert hits and hits[0].relevance in {"medium", "high"}


# ---------------------------------------------------------------------------
# Keyword scorer invariants: query-token dedup and per-term TF saturation
# ---------------------------------------------------------------------------


def test_repeated_query_token_counts_once_in_keyword_scorer() -> None:
    """Stopword stripping turns reduplicated phrases ('end to end') into a
    repeated token; the scoring loop must use set semantics like the
    coverage bookkeeping already does, not double the repeated word's
    body contribution."""
    now = datetime.now(timezone.utc)
    b = _memory("The front-end build uses Vite")
    dup_score, dup_matched = score_memory(b, ["end", "end", "testing"], now=now)
    dedup_score, dedup_matched = score_memory(b, ["end", "testing"], now=now)
    assert dup_score == dedup_score
    assert dup_matched == dedup_matched


def test_reduplicated_phrase_query_no_longer_doubles_offtopic_memory() -> None:
    """End-to-end repro: 'end to end testing' scored the front-end build
    memory at exactly 2x the on-topic testing memory because the
    duplicated 'end' re-added its contribution. With dedup both match one
    term apiece and tie — no more 2:1 inversion."""
    same_time = datetime(2026, 1, 1, 12, 0, 0, tzinfo=timezone.utc)
    a = _memory(
        "Prefers pytest for integration testing of the handlers", created=same_time
    )
    b = _memory("The front-end build uses Vite", created=same_time)
    hits = search([a, b], "end to end testing", mode="keyword", now=same_time)
    assert len(hits) == 2
    assert hits[0].score == hits[1].score


def test_keyword_full_coverage_beats_single_term_spam() -> None:
    """The property the coverage-multiplier comment claims: 'foo bar'
    ranks above 'foo foo foo' for query ['foo', 'bar']. Unbounded body TF
    used to overrun the 2x-capped multiplier (2.475 vs 2.2); the per-term
    TF cap makes the documented property actually hold."""
    now = datetime.now(timezone.utc)
    spam = _memory("foo foo foo")
    full = _memory("foo bar")
    spam_score, _ = score_memory(spam, ["foo", "bar"], now=now)
    full_score, _ = score_memory(full, ["foo", "bar"], now=now)
    assert full_score > spam_score


def test_keyword_tf_cap_ranks_full_coverage_first() -> None:
    """Audit repro: a fresher docker cheat-sheet (one query term, repeated
    7x) outranked the full-coverage 'high' match in keyword mode, and the
    structural keyword-vs-BM25 RRF tie handed hybrid rank 1 to the newer
    wrong memory. With saturated TF both modes agree on the genuine hit."""
    now = datetime.now(timezone.utc)
    cheat = _memory(
        "Docker cheatsheet: docker compose v2 is invoked as docker compose, "
        "not docker-compose. Install docker via colima; the docker daemon "
        "socket lives at ~/.colima/docker.sock.",
        created=now - timedelta(days=1),
    )
    ontopic = _memory(
        "Homelab containers: docker stack uses restart policy "
        "unless-stopped on every service.",
        created=now - timedelta(days=30),
    )
    modes: tuple[SearchMode, ...] = ("keyword", "hybrid")
    for mode in modes:
        hits = search([cheat, ontopic], "docker restart policy", mode=mode, now=now)
        assert hits and hits[0].id == ontopic.id, f"inversion in mode={mode}"


def test_keyword_single_term_tf_discriminates_above_cap() -> None:
    """Round-88 audit repro: query 'redis' — a focal memory with six
    redis mentions (20 days old) must outrank an incidental two-mention
    memory written today. The per-term TF cap's invariant proof only
    covers n >= 2; at n == 1 it forced raw 2 vs 2, recency decided
    keyword mode, and the mirrored RRF tie's created-desc tiebreaker
    handed hybrid rank 1 (which expand_top inlines) to the incidental
    doc. The n == 1 log1p residual restores TF ordering in both modes;
    multi-term behavior stays byte-identical (see the cap tests above)."""
    now = datetime.now(timezone.utc)
    focal = _memory(
        "redis tuning notes: redis maxmemory 2gb, redis appendonly yes, "
        "redis save disabled; benchmark redis with redis-benchmark.",
        created=now - timedelta(days=20),
    )
    incidental = _memory(
        "Deployed the new cache service today; redis backs sessions and "
        "redis backs the queue.",
        created=now,
    )
    modes: tuple[SearchMode, ...] = ("keyword", "hybrid")
    for mode in modes:
        hits = search([focal, incidental], "redis", mode=mode, now=now)
        assert hits and hits[0].id == focal.id, f"inversion in mode={mode}"


def test_keyword_single_term_tf_residual_is_sublinear() -> None:
    """The n == 1 carve-out must not reopen the spam door it was capped
    for: the residual is logarithmic, so a 100-mention body earns
    ~2 + log1p(98) ≈ 6.6 raw — monotone above a six-mention doc, nowhere
    near linear TF's 100. Pin both directions: more mentions still rank
    higher, but the ratio stays in log territory."""
    now = datetime.now(timezone.utc)
    six = _memory(("redis " * 6).strip())
    spam = _memory(("redis " * 100).strip())
    s_six, _ = score_memory(six, ["redis"], now=now)
    s_spam, _ = score_memory(spam, ["redis"], now=now)
    assert s_spam > s_six  # monotone in TF above the cap
    assert s_spam < s_six * 3  # sub-linear: ~1.8x, not ~16x


# ---------------------------------------------------------------------------
# Kebab/snake expansion on indexed text
#
# `tokenize` keeps `python-frontmatter` as one token by design (so an exact
# query for the joined form ranks tightest). For the relaxed direction —
# query a single component, hit a body that contains the joined form — we
# expand on the indexed side only. Asymmetric: bodies/scopes widen, query
# stays specific.
# ---------------------------------------------------------------------------


def test_kebab_body_findable_by_component() -> None:
    """A body containing `python-frontmatter` should hit a query for `python`
    or `frontmatter` alone — without that, kebab-named libraries, ULIDs,
    package slugs, etc. become unsearchable by their parts.
    """
    a = _memory("we vendored python-frontmatter to drop the deprecated dep")
    assert any(h.id == a.id for h in search([a], "python"))
    assert any(h.id == a.id for h in search([a], "frontmatter"))


def test_kebab_body_still_matches_joined_query() -> None:
    """Index-side expansion must not regress the exact-form match."""
    a = _memory("we vendored python-frontmatter to drop the deprecated dep")
    hits = search([a], "python-frontmatter")
    assert hits and hits[0].id == a.id
    assert "python-frontmatter" in hits[0].match_terms


def test_kebab_query_does_not_match_unrelated_component_body() -> None:
    """Asymmetry guard: querying `python-frontmatter` should NOT pull in a
    body that only mentions plain `python`. The query is specific intent;
    we don't want every Python memory surfaced.
    """
    a = _memory("python is a great general-purpose language")
    assert search([a], "python-frontmatter") == []


def test_kebab_scope_findable_by_component() -> None:
    """A memory tagged `projects:foo-bar` should hit a query for `bar`.
    Without component-level scope expansion, nested project slugs become
    invisible to natural one-word queries.
    """
    a = _memory("body without the keyword", scopes=["projects:foo-bar"])
    hits = search([a], "bar")
    assert any(h.id == a.id for h in hits)


def test_kebab_underscore_treated_like_hyphen() -> None:
    """`zephyr_quartz_9417` should split the same way as `zephyr-quartz-9417`."""
    a = _memory("identifier zephyr_quartz_9417 in the logs")
    assert any(h.id == a.id for h in search([a], "zephyr"))
    assert any(h.id == a.id for h in search([a], "quartz"))


# ---------------------------------------------------------------------------
# find_similar — content dedup at write time
#
# Symmetric Jaccard on stopword-stripped token sets with pairwise-aware kebab
# expansion (a compound expands into its parts only when the other side lacks
# it — see _pairwise_content_jaccard). >= 0.75 is "high" (block the write);
# >= 0.40 is "medium" (surface as related); below is ignored. Recency is
# irrelevant — two memories aren't more or less duplicate based on age.
# ---------------------------------------------------------------------------


def test_find_similar_identical_body_is_high() -> None:
    """Byte-identical bodies should always trip the high-similarity tier."""
    body = "vendored python-frontmatter to drop the deprecated codecs.open call"
    a = _memory(body)
    hits = find_similar(body, [a])
    assert len(hits) == 1
    assert hits[0].id == a.id
    assert hits[0].relevance == "high"
    assert hits[0].similarity >= 0.99


def test_find_similar_near_duplicate_is_high() -> None:
    """Bodies that share most content tokens should still be flagged high."""
    a = _memory("vendored python-frontmatter to drop the deprecated codecs.open call")
    candidate = "vendored python-frontmatter so we can drop the deprecated codecs.open"
    hits = find_similar(candidate, [a])
    assert hits and hits[0].relevance == "high"


def test_find_similar_partial_overlap_is_medium() -> None:
    """~60% overlap is the "related but not duplicate" zone (>=0.40, <0.75)."""
    # tokens(a) = {kubernetes, ingress, nginx, tls}
    # tokens(candidate) = {kubernetes, ingress, nginx, logging}
    # intersection = 3, union = 5, jaccard = 0.6 → medium.
    a = _memory("kubernetes ingress nginx tls")
    candidate = "kubernetes ingress nginx logging"
    hits = find_similar(candidate, [a])
    assert hits and hits[0].relevance == "medium"


def test_find_similar_unrelated_returns_empty() -> None:
    a = _memory("kubernetes ingress nginx tls termination notes")
    candidate = "user prefers tabs over spaces in editor config"
    assert find_similar(candidate, [a]) == []


def test_find_similar_empty_body_returns_empty() -> None:
    """No content tokens to compare → nothing to dedup against."""
    a = _memory("python frontmatter library notes")
    assert find_similar("", [a]) == []
    # All stopwords → also empty after stripping.
    assert find_similar("the and or but is", [a]) == []


def test_find_similar_skips_all_stopword_existing() -> None:
    """An existing memory whose body is pure filler shouldn't be a "match"
    for any new write — its stripped token set is empty."""
    a = _memory("the and or but is")
    hits = find_similar("kubernetes ingress nginx", [a])
    assert hits == []


def test_find_similar_orders_by_similarity_desc() -> None:
    a = _memory("kubernetes ingress nginx tls termination notes for cluster")
    b = _memory("kubernetes ingress nginx tls termination configuration")
    c = _memory("kubernetes ingress nginx general notes")

    candidate = "kubernetes ingress nginx tls termination"
    hits = find_similar(candidate, [a, b, c])
    similarities = [h.similarity for h in hits]
    assert similarities == sorted(similarities, reverse=True)


def test_find_similar_kebab_expansion_is_symmetric() -> None:
    """A body using kebab notation should match a body that spells it out
    (and vice versa). The asymmetry in `score_memory` is for the search
    direction; for dedup the compound expands whenever the other side
    lacks it, so equivalent phrasings collapse together regardless of
    which side used the kebab form.
    """
    kebab = _memory("python-frontmatter library is unmaintained, vendored locally")
    spaced_candidate = "python frontmatter library is unmaintained, vendored locally"
    hits = find_similar(spaced_candidate, [kebab])
    assert hits and hits[0].relevance in {"high", "medium"}


def test_find_similar_shared_compound_does_not_inflate_jaccard() -> None:
    """Regression: symmetric kebab expansion multiplied a compound BOTH
    sides share — expanding `docker-compose` on both sides added the same
    two part-tokens to intersection and union, which strictly increases
    Jaccard whenever J < 1. Two DISTINCT per-environment facts went from
    raw 0.714 to 0.778, crossing the 0.75 write-blocking line purely
    from expansion. With pairwise-aware expansion the shared compound
    stays one token: the pair surfaces as `medium` (related), not
    `high` (write-blocking)."""
    prod = _memory("docker-compose stack restarts grafana automatically prod")
    dev_candidate = "docker-compose stack restarts grafana automatically dev"
    hits = find_similar(dev_candidate, [prod])
    assert hits, "the pair is genuinely related — it must still surface"
    assert hits[0].relevance == "medium"
    assert hits[0].similarity < 0.75


def test_find_similar_version_drift_duplicate_blocks() -> None:
    """Round-88 audit repro: version-bump near-duplicates ('Postgres
    16.3 ...' vs 'Postgres 16 ...') are the canonical same-fact drift
    the dedup gate exists to block, but `_kebab_parts` had no dotted
    split, so the pair's expansion never intersected on '16' and the
    Jaccard sat below the 0.75 write-blocking line ('medium' — write
    proceeds). With the dotted pairwise expansion the pair lands at
    exactly 6/8 = 0.75 (intersection gains '16'; union carries
    '16.3'/'16'/'3'), crossing into 'high'. Deliberately the minimal
    five-shared-token fixture: one shared token fewer and the fix can't
    reach the line, one more and the pre-fix code already blocked."""
    existing = _memory("Postgres 16.3 pinned for the homelab backup stack")
    candidate = "Postgres 16 pinned for the homelab backup stack"
    hits = find_similar(candidate, [existing])
    assert hits and hits[0].relevance == "high"
    assert hits[0].similarity >= 0.75


def test_find_similar_flags_nfc_duplicate_of_nfd_body() -> None:
    """An NFC re-statement of a body originally saved in NFD form is an
    exact-text duplicate and must trip the high tier. Before the
    combining-mark fold, the NFD original tokenized to fragments
    ('tjo', 'rn') and the byte-identical-looking duplicate scored 0.31
    Jaccard — sailing through the write-dedup gate."""
    body = "Sommarstugan ligger på Tjörn; nyckeln hänger hos grannen Görel."
    nfd_original = _memory(unicodedata.normalize("NFD", body))
    hits = find_similar(body, [nfd_original])
    assert hits and hits[0].relevance == "high"
    assert hits[0].similarity >= 0.99


def test_find_similar_ignores_recency() -> None:
    """A year-old memory should still flag as a duplicate if the content
    overlaps. Dedup is a content question, not a recency one.
    """
    old = _memory(
        "vendored python-frontmatter to drop the deprecated codecs.open call",
        created=datetime.now(timezone.utc) - timedelta(days=365),
    )
    candidate = "vendored python-frontmatter to drop the deprecated codecs.open call"
    hits = find_similar(candidate, [old])
    assert hits and hits[0].relevance == "high"


# ---------------------------------------------------------------------------
# Tokenizer v2 — CJK bigrams, plural stemming, multilingual stopwords
# (the six deferred segmentation/inflection findings from the 2026-06-09
# extractor hunt, shipped as one coherent feature)
# ---------------------------------------------------------------------------


def test_stem_folds_plural_query_onto_singular_body() -> None:
    """Audit repro ('no stemming anywhere in the pipeline'): users
    naturally pluralize when asking — 'what do I have about standups?' —
    while bodies record the singular. Exact-equality matching made that a
    total miss in every lexical ranker. The light stemmer folds the
    inflection symmetrically, so the query now hits in keyword, bm25,
    and hybrid modes, and a partially-matching phrasing at least
    surfaces the memory instead of returning nothing."""
    body = _memory("Daily standup is at 9:15 in the office")
    for mode in ("keyword", "bm25", "hybrid"):
        hits = search([body], "standups", mode=mode)
        assert hits, f"plural query missed singular body in mode={mode}"
        assert hits[0].relevance == "high"
    assert search([body], "standups schedule", mode="hybrid")


def test_stem_equality_pairs() -> None:
    """The stem is an index KEY, not a word — what matters is that both
    inflections of one lexeme land on the same key. The final-e
    normalisation is what lets '-es attachment' ambiguity fold both
    ways: 'branches' (branch+es) and 'caches' (cache+s) both end in
    'ches' and no dictionary-free rule can split them, but collapsing
    final 'e' everywhere makes both pairs meet."""
    pairs = [
        ("standups", "standup"),
        ("branches", "branch"),
        ("caches", "cache"),
        ("fixes", "fix"),
        ("boxes", "box"),
        ("policies", "policy"),
        ("queries", "query"),
        ("classes", "class"),
        ("repos", "repo"),
        ("files", "file"),
        ("dotfiles", "dotfile"),
        ("migrations", "migration"),
        ("containers", "container"),
        ("indexes", "index"),
        ("cookies", "cookie"),
        ("movies", "movie"),
        ("stories", "story"),
        ("aliases", "alias"),
    ]
    for plural, singular in pairs:
        assert tokenize(plural) == tokenize(singular), (plural, singular)


def test_stem_guards() -> None:
    """The conservative edges: guards that keep the stemmer from
    manufacturing noise. Stopwords are exempt by surface form ('does'
    must not leak the content token 'doe' past the audit gate);
    rule-chain results that LAND on a stopword revert ('ones' must not
    strip-then-e-drop into the stopword 'on'); 'ss'/'us'/'is' endings,
    digit-final acronyms, and 3-letter tokens stay whole."""
    assert tokenize("does") == ["does"]
    assert tokenize("news") == ["news"]
    assert tokenize("k8s") == ["k8s"]
    assert tokenize("aws dns yes") == ["aws", "dns", "yes"]
    assert tokenize("status class basis redis") == [
        "status",
        "class",
        "basis",
        "redis",
    ]
    # e-drop blocked when the result would be a stopword: 'note' -> 'not'
    # and 'theme' -> 'them' both stay whole, so 'notes'/'themes' still
    # meet their singulars.
    assert tokenize("notes") == tokenize("note") == ["note"]
    assert tokenize("themes") == tokenize("theme") == ["theme"]
    assert tokenize("ones") == tokenize("one") == ["one"]


def test_stem_final_y_normalisation_symmetric() -> None:
    """The '-ies' → 'y' rule vs the final-e drop used to split the -ie
    noun class across two keys: cookies → 'cooky' while cookie →
    'cooki', so plural and singular could NEVER meet (same for movies /
    rookies / hoodies) — violating the module's own symmetry invariant.
    The final-y → 'i' rewrite mirrors the final-e rule so both
    inflection paths land on ONE key, and carries 'y' singulars onto
    their plurals' key (policy → 'polici' == policies)."""
    assert tokenize("cookies") == tokenize("cookie") == ["cooki"]
    assert tokenize("hoodies") == tokenize("hoodie") == ["hoodi"]
    assert tokenize("policies") == tokenize("policy") == ["polici"]
    # Same guards as the e-drop: sub-4-char stems keep their 'y', so
    # 'guys' still meets the 3-char early-returned 'guy' (and 'skies'
    # meets 'sky' via the same length gate after the '-ies' rule).
    assert tokenize("guys") == tokenize("guy") == ["guy"]
    assert tokenize("skies") == tokenize("sky") == ["sky"]


def test_stem_s_final_singular_meets_es_plural() -> None:
    """Singulars ending in 's' that escape the 'ss'/'us'/'is' guard
    stemmed AWAY from their own '-es' plural: 'aliases' stripped back
    to the singular's surface form ('alias') while 'alias' itself
    dropped to 'alia' — a guaranteed miss in every ranker and the FTS
    index. The `_STEM_EXCEPTIONS` pins put both inflections on the
    surface-form key."""
    for plural, singular in [
        ("aliases", "alias"),
        ("atlases", "atlas"),
        ("biases", "bias"),
        ("canvases", "canvas"),
        ("lenses", "lens"),
    ]:
        assert tokenize(plural) == tokenize(singular) == [singular], (
            plural,
            singular,
        )


def test_stem_acronym_plurals_fold_to_singular() -> None:
    """The mirror image of the `_STEM_EXCEPTIONS` class: acronym plurals
    whose '-s' lands ON the 'ss'/'us'/'is' singular guard ('apis',
    'gpus') were pinned whole while their 3-char singulars early-return
    whole — a total cross-inflection miss in every ranker and the FTS
    index ('APIs' never found a body saying 'GitHub API rate limits').
    The `_ACRONYM_PLURALS` surface map folds the plural before the
    suffix rules run."""
    from bettermemory.search import fts_match_query

    for plural, singular in [
        ("apis", "api"),
        ("clis", "cli"),
        ("cpus", "cpu"),
        ("gpus", "gpu"),
        ("guis", "gui"),
        ("skus", "sku"),
        ("uris", "uri"),
    ]:
        assert tokenize(plural) == tokenize(singular) == [singular], (
            plural,
            singular,
        )
    # The guard's own members are singulars and stay pinned.
    assert tokenize("status analysis basis redis iris travis") == [
        "status",
        "analysis",
        "basis",
        "redis",
        "iris",
        "travis",
    ]
    # Both sides of the FTS MATCH speak the folded form.
    assert fts_match_query("APIs", held=lambda word: False) == '"api"'
    # End-to-end audit repro: plural query, singular body, every ranker.
    body = _memory("GitHub API rate limits")
    for mode in ("keyword", "bm25", "hybrid"):
        hits = search([body], "APIs", mode=mode)
        assert hits, f"'APIs' missed the 'API' body in mode={mode}"
        assert hits[0].relevance == "high"


def test_stem_applies_per_compound_segment() -> None:
    """Compounds stem segment-by-segment so the whole token, its
    `_expand_kebab` parts, and the `_kebab_parts` conjunctive fallback
    all speak the same stemmed form."""
    assert tokenize("docker-containers") == ["docker-container"]
    assert tokenize("feature_branches") == ["featur-branch"]


def test_cjk_body_searchable_via_bigrams() -> None:
    """Audit repro ('CJK memory bodies tokenize as one giant token'):
    the exact body from the finding. Every realistic query — a word, a
    compound, a fragment — previously scored zero in all rankers; with
    symmetric bigram segmentation they all hit."""
    body = _memory("東京オフィスは2026年に移転する予定")
    for query in ("東京", "移転", "東京オフィス", "2026"):
        for mode in ("keyword", "bm25", "hybrid"):
            hits = search([body], query, mode=mode)
            assert hits, f"CJK query {query!r} missed in mode={mode}"
    # An unrelated CJK query stays a miss — bigrams don't hand out
    # matches for free.
    assert search([body], "大阪城", mode="hybrid") == []


def test_cjk_bigram_tokenization_shapes() -> None:
    """Bigram mechanics: runs of length >= 2 emit overlapping bigrams,
    a stranded single char emits itself, and mixed-script tokens keep
    their Latin/digit chunks whole alongside the bigrams."""
    assert tokenize("東京") == ["東京"]
    assert tokenize("車") == ["車"]
    assert tokenize("2026年に移転") == ["2026", "年に", "に移", "移転"]


def test_cjk_single_char_query_matches_inside_runs() -> None:
    """Audit repro: runs >= 2 emitted bigrams ONLY and matching is exact
    token equality, so query '猫' scored zero in every ranker against a
    body plainly containing 猫 — and inconsistently, '年' matched
    '2026年' (char stranded alone) but not '2026年に移転' (char alive
    only inside bigrams). The index side now emits each bigram's chars
    (`_expand_kebab`), so a single-char query hits inside runs."""
    body = _memory("黒い猫を飼っている")
    for mode in ("keyword", "bm25", "hybrid"):
        hits = search([body], "猫", mode=mode)
        assert hits, f"single-char CJK query missed in mode={mode}"
        assert hits[0].relevance == "high"
    # Both placements of 年 now match — the stranded-vs-run split is gone.
    for text in ("2026年", "2026年に移転"):
        assert search([_memory(text)], "年"), text
    # A char the body never contains is still a miss.
    assert search([body], "犬") == []


def test_cjk_unigrams_widen_index_side_only() -> None:
    """Pin the asymmetry decision: the persisted FTS stream AND the live
    ranker body streams emit unigrams alongside bigrams — parity by
    construction, both run through `_expand_kebab` — while the query
    side stays narrow, so a multi-char CJK query keeps bigram phrase
    semantics instead of matching on any shared char."""
    from bettermemory.search import _expand_kebab, fts_index_text

    body = "黒い猫を飼っている"
    toks = fts_index_text(body).split()
    assert "猫" in toks and "黒" in toks  # unigrams in the index stream
    assert "い猫" in toks and "猫を" in toks  # bigrams kept
    assert toks == _expand_kebab(tokenize(body))  # ranker-side parity
    # Query tokenization stays bigrams-only: '東京' shares the char 京
    # with '京都' but must not match a body about Kyoto.
    assert tokenize("東京") == ["東京"]
    assert search([_memory("京都に住んでいる")], "東京") == []


def test_multilingual_stopwords_query_side() -> None:
    """Audit repro (multilingual stopword lists): non-English filler no
    longer counts as content, and the collision curation binds across
    ALL four lists. Every documented exclusion must survive stripping —
    the first cut of the lists absorbed 'todo', 'sin' (promised out for
    sin()), 'su', SES, sans-serif and friends, zeroing single-word
    recall on live developer vocabulary."""
    from bettermemory.search import _strip_stopwords

    assert _strip_stopwords(tokenize("och att det som en av")) == []
    assert _strip_stopwords(tokenize("der und sind nicht auch")) == []
    assert _strip_stopwords(tokenize("le la les dans avec")) == []
    assert _strip_stopwords(tokenize("el los por cuando donde")) == []
    # Folded spellings match what folded tokens look like.
    assert _strip_stopwords(tokenize("är på över")) == ["over"]
    # Deliberate skips (documented collisions) survive stripping.
    kept = _strip_stopwords(tokenize("vi man du mit war"))
    assert kept == ["vi", "man", "du", "mit", "war"]
    # The full documented exclusion set — one entry per curated-out
    # collision at the `_STOPWORDS_SV`..`_STOPWORDS_ES` definitions.
    # Assert survival rather than exact spelling: the stemmer may fold
    # the surface form ('todos' → 'todo', 'finns' → 'finn'), and a fold
    # landing ON a stopword is exactly the leak this pins against.
    excluded = (
        "todo todos su dom hat uber die ist para fur hay si finns sans ses sin"
    ).split()
    for word in excluded:
        assert _strip_stopwords(tokenize(word)), (
            f"documented exclusion {word!r} was stripped as a stopword"
        )
    # End-to-end spot check on the flagship regression: single-word
    # queries for the promised-out vocabulary must reach the ranker.
    body = _memory("TODO: fix the sin() rounding in the eval parser")
    assert search([body], "todo")
    assert search([body], "sin")


def test_swedish_query_hits_english_body() -> None:
    """End-to-end: a natural Swedish retrieval phrasing is filler plus
    one content token, so the on-topic memory now labels 'high' instead
    of drowning in an inflated coverage denominator. ('finns' — this
    test's original filler — moved to the searchable side in the
    collision re-curation, so the phrasing sticks to words that stayed
    stopwords.)"""
    body = _memory("Postgres 16 runs on the NAS")
    hits = search([body], "vad har jag om postgres")
    assert hits and hits[0].relevance == "high"


def test_fts_match_query_emits_normalised_tokens_only() -> None:
    """Schema v4 indexes `fts_index_text` output, so the MATCH builder
    emits tokenize()'s normal forms directly — no raw-symbol OR arm
    ('c++') and no unstemmed spellings — and of the other spellings of a
    word (`word_forms`) those a memory holds."""
    from bettermemory.search import fts_match_query

    def match(query: str, *held: str) -> str:
        return fts_match_query(query, held=held.__contains__)

    assert match("C++ modules") == '"cpp" OR "modul"'
    assert match("standups") == '"standup"'
    assert match("claude-code") == '("claud-cod" OR ("claud" AND "cod"))'
    assert match("commit", "committing") == '("commit" OR "committing")'
    assert match("pager duty", "pagerduti") == (
        '("pager" OR "pagerduti") OR ("duti" OR "pagerduti")'
    )
    assert match("PaymentService") == '("paymentservic" OR ("payment" AND "servic"))'


def test_fts_index_text_carries_stems_bigrams_and_parts() -> None:
    """`fts_index_text` is the indexed side of prefilter/ranker parity:
    it must carry the stemmed forms, the CJK bigrams, and the kebab
    expansion (compound plus parts) the rankers score."""
    from bettermemory.search import fts_index_text

    text = fts_index_text("Claude-Code caches 東京タワー data")
    toks = text.split()
    assert "claud-cod" in toks  # compound, stemmed per segment
    assert "claud" in toks and "cod" in toks  # expanded parts
    assert "cach" in toks  # 'caches' stem
    assert "東京" in toks and "京タ" in toks  # bigrams


def test_ascii_normalization_invariance() -> None:
    """The two lemmas `_tokenize_impl`'s ASCII fast path rests on:

    - no ASCII char changes under NFKC or NFD (per-char identity), and
    - no ASCII char is a combining mark, so a pure-ASCII string can
      never compose either — normalize() is identity on any `isascii()`
      string, `_fold_diacritics` strips nothing, and skipping both is
      stream-safe.

    These are Unicode stability guarantees, but the fast path is only
    correct while they hold for the running interpreter — pin them so a
    unicodedata surprise fails here, not as silent stream drift."""
    ascii_all = "".join(map(chr, range(128)))
    assert unicodedata.normalize("NFKC", ascii_all) == ascii_all
    assert unicodedata.normalize("NFD", ascii_all) == ascii_all
    assert all(not unicodedata.combining(ch) for ch in ascii_all)


def test_fold_diacritics_fast_path_equals_nfd_reference() -> None:
    """Old-vs-new equivalence for the `_fold_diacritics` translate fast
    path: byte equality against the reference NFD fold (the pre-table
    implementation, spelled inline) over a broad Unicode sample. Pins
    the two lemmas the `_LATIN_FOLD_TABLE` comment states — the fold is
    per-char decomposable, and the table agrees with the reference on
    every code point the gate admits — so drift here means the table
    and the gate regex changed out of step."""
    from bettermemory.search import _FOLD_FALLBACK_RE, _fold_diacritics

    def reference(text: str) -> str:
        return "".join(
            ch
            for ch in unicodedata.normalize("NFD", text)
            if not unicodedata.combining(ch)
        )

    # Exhaustive over the gate-admitted range: every char alone, and the
    # whole range as one translate call.
    covered = "".join(map(chr, range(0x180)))
    for ch in covered:
        assert _fold_diacritics(ch) == reference(ch), f"U+{ord(ch):04X}"
    assert _fold_diacritics(covered) == reference(covered)
    # The fast path must actually FIRE for the workload it exists for:
    # Latin-diacritic prose, newlines and tabs included.
    assert not _FOLD_FALLBACK_RE.search("sommarstugan ligger\npå tjörn\tän")

    # Combining marks and the Angstrom sign are spelled in \u escapes:
    # an NFC-normalising editor would silently recompose the literal
    # glyphs ('a' + U+0308 into 'ä', U+212B into U+00C5), rewriting the
    # very inputs that exercise the fallback boundary.
    samples = [
        "",
        "Sommarstugan ligger på Tjörn — nyckeln hänger hos Görel",
        unicodedata.normalize("NFD", "Tjörn crème brûlée"),
        # Marks in both orders (ccc 220/230): canonical reordering fires
        # inside NFD; both spellings must fold to bare 'a a'.
        "a\u0323\u0308 a\u0308\u0323",
        # Latin Extended-B carries real folds OUTSIDE the table — these
        # must route to the reference path, not pass through unfolded.
        "ǎǹǔ pinyin",
        "\u212bngström",  # precomposed singleton beyond the gate
        "Ελληνικά ώρα Русский й",
        "Tiếng Việt",
        "한국어 메모리 テスト 東京",
        "🇸🇪 flaggan 𝔘𝔫𝔦𝔠𝔬𝔡𝔢",
    ]
    for s in samples:
        assert _fold_diacritics(s) == reference(s), ascii(s)

    # Deterministic pseudo-random strings over an alphabet mixing
    # gate-admitted chars, combining marks, foldable chars beyond the
    # gate, and non-Latin scripts — samples the fast path, the fallback,
    # and the boundary between them beyond the hand-picked shapes.
    rng = random.Random(0x5EED)
    alphabet = covered + "\u0300\u0301\u0308\u0323" + "ǎǔḯ\u212b東й한ば"
    for _ in range(300):
        s = "".join(rng.choice(alphabet) for _ in range(rng.randrange(0, 40)))
        assert _fold_diacritics(s) == reference(s), ascii(s)


# Golden token streams, generated at 3.12.0 (commit 1353141) BEFORE the
# once-per-search token threading and the ASCII fast path landed — byte
# equality against these proves the perf work never touched the streams.
# The `fts` column is the PERSISTED stream (schema v4 indexes
# `fts_index_text` output), so any drift here would demand the
# SCHEMA_VERSION bump the perf change is contractually barred from.
# Corpus: plurals/stems, contractions, symbol aliases, kebab/snake,
# dotted numerics, diacritics, CJK bigrams, fullwidth/halfwidth folds,
# Hangul/Thai segmentation, mixed script, and stopword-bearing prose in
# all five stopword languages (bodies KEEP stopwords — only query-side
# stripping removes them, which `_strip_stopwords` tests pin).
_STREAM_GOLDENS: list[tuple[str, list[str], list[str], str]] = [
    (
        "The standups and retros are Kai's favorite meetings",
        ["the", "standup", "and", "retro", "are", "kai", "favorit", "meeting"],
        ["the", "standups", "and", "retros", "are", "kai", "favorite", "meetings"],
        "the standup and retro are kai favorit meeting",
    ),
    (
        "docker_compose caches C++ and C# builds; what's in .NET 3.12.1?",
        [
            "docker-compos",
            "cach",
            "cpp",
            "and",
            "csharp",
            "build",
            "what",
            "in",
            "dotnet",
            "3.12.1",
        ],
        [
            "docker-compose",
            "caches",
            "cpp",
            "and",
            "csharp",
            "builds",
            "what",
            "in",
            "dotnet",
            "3.12.1",
        ],
        "docker-compos docker compos cach cpp and csharp build what in dotnet 3.12.1 3 12 1",
    ),
    (
        "pre- and post-deploy checks for k8s aliases atlas news classes policies",
        [
            "pre",
            "and",
            "post-deploi",
            "check",
            "for",
            "k8s",
            "alias",
            "atlas",
            "news",
            "class",
            "polici",
        ],
        [
            "pre",
            "and",
            "post-deploy",
            "checks",
            "for",
            "k8s",
            "aliases",
            "atlas",
            "news",
            "classes",
            "policies",
        ],
        "pre and post-deploi post deploi check for k8s alias atlas news class polici",
    ),
    (
        "cookies movie branches caches trees don't they're I'm users' o'clock",
        [
            "cooki",
            "movi",
            "branch",
            "cach",
            "tree",
            "don",
            "they",
            "i",
            "user",
            "o",
            "clock",
        ],
        [
            "cookies",
            "movie",
            "branches",
            "caches",
            "trees",
            "don",
            "they",
            "i",
            "users",
            "o",
            "clock",
        ],
        "cooki movi branch cach tree don they i user o clock",
    ),
    (
        "Zürich café Mañana Tjörn niño",
        ["zurich", "caf", "manana", "tjorn", "nino"],
        ["zurich", "cafe", "manana", "tjorn", "nino"],
        "zurich caf manana tjorn nino",
    ),
    (
        "東京オフィスは移転する 2026年に移転",
        [
            "東京",
            "京オ",
            "オフ",
            "フィ",
            "ィス",
            "スは",
            "は移",
            "移転",
            "転す",
            "する",
            "2026",
            "年に",
            "に移",
            "移転",
        ],
        [
            "東京",
            "京オ",
            "オフ",
            "フィ",
            "ィス",
            "スは",
            "は移",
            "移転",
            "転す",
            "する",
            "2026",
            "年に",
            "に移",
            "移転",
        ],
        "東京 東 京 京オ 京 オ オフ オ フ フィ フ ィ ィス ィ ス スは ス は は移 は 移 移転 移 転 転す 転 す する す る 2026 年に 年 に に移 に 移 移転 移 転",
    ),
    (
        "ＧＰＵ２０２６ ｻｰﾊﾞｰ サーバー m² ﬁle ㎞",
        ["gpu2026", "サー", "ーハ", "ハー", "サー", "ーハ", "ハー", "m2", "fil", "km"],
        ["gpu2026", "サー", "ーハ", "ハー", "サー", "ーハ", "ハー", "m2", "file", "km"],
        "gpu2026 サー サ ー ーハ ー ハ ハー ハ ー サー サ ー ーハ ー ハ ハー ハ ー m2 fil km",
    ),
    # Hangul + Thai, spelled in \u escapes: the NFD fold decomposes the
    # typed syllables into Jamo (U+11xx) that recompose under NFC, so a
    # literal-glyph spelling of the EXPECTED side would be silently
    # rewritten by any NFC-normalising editor — escapes pin the exact
    # code points.
    (
        "\ud55c\uad6d\uc5b4 \uba54\ubaa8\ub9ac \ud14c\uc2a4\ud2b8 \u0e17\u0e14\u0e2a\u0e2d\u0e1a\u0e20\u0e32\u0e29\u0e32\u0e44\u0e17\u0e22",
        [
            "\u1112\u1161",
            "\u1161\u11ab",
            "\u11ab\u1100",
            "\u1100\u116e",
            "\u116e\u11a8",
            "\u11a8\u110b",
            "\u110b\u1165",
            "\u1106\u1166",
            "\u1166\u1106",
            "\u1106\u1169",
            "\u1169\u1105",
            "\u1105\u1175",
            "\u1110\u1166",
            "\u1166\u1109",
            "\u1109\u1173",
            "\u1173\u1110",
            "\u1110\u1173",
            "\u0e17\u0e14",
            "\u0e14\u0e2a",
            "\u0e2a\u0e2d",
            "\u0e2d\u0e1a",
            "\u0e1a\u0e20",
            "\u0e20\u0e32",
            "\u0e32\u0e29",
            "\u0e29\u0e32",
            "\u0e32\u0e44",
            "\u0e44\u0e17",
            "\u0e17\u0e22",
        ],
        [
            "\u1112\u1161",
            "\u1161\u11ab",
            "\u11ab\u1100",
            "\u1100\u116e",
            "\u116e\u11a8",
            "\u11a8\u110b",
            "\u110b\u1165",
            "\u1106\u1166",
            "\u1166\u1106",
            "\u1106\u1169",
            "\u1169\u1105",
            "\u1105\u1175",
            "\u1110\u1166",
            "\u1166\u1109",
            "\u1109\u1173",
            "\u1173\u1110",
            "\u1110\u1173",
            "\u0e17\u0e14",
            "\u0e14\u0e2a",
            "\u0e2a\u0e2d",
            "\u0e2d\u0e1a",
            "\u0e1a\u0e20",
            "\u0e20\u0e32",
            "\u0e32\u0e29",
            "\u0e29\u0e32",
            "\u0e32\u0e44",
            "\u0e44\u0e17",
            "\u0e17\u0e22",
        ],
        "\u1112\u1161 \u1112 \u1161 \u1161\u11ab \u1161 \u11ab \u11ab\u1100 \u11ab \u1100 \u1100\u116e \u1100 \u116e \u116e\u11a8 \u116e \u11a8 \u11a8\u110b \u11a8 \u110b \u110b\u1165 \u110b \u1165 \u1106\u1166 \u1106 \u1166 \u1166\u1106 \u1166 \u1106 \u1106\u1169 \u1106 \u1169 \u1169\u1105 \u1169 \u1105 \u1105\u1175 \u1105 \u1175 \u1110\u1166 \u1110 \u1166 \u1166\u1109 \u1166 \u1109 \u1109\u1173 \u1109 \u1173 \u1173\u1110 \u1173 \u1110 \u1110\u1173 \u1110 \u1173 \u0e17\u0e14 \u0e17 \u0e14 \u0e14\u0e2a \u0e14 \u0e2a \u0e2a\u0e2d \u0e2a \u0e2d \u0e2d\u0e1a \u0e2d \u0e1a \u0e1a\u0e20 \u0e1a \u0e20 \u0e20\u0e32 \u0e20 \u0e32 \u0e32\u0e29 \u0e32 \u0e29 \u0e29\u0e32 \u0e29 \u0e32 \u0e32\u0e44 \u0e32 \u0e44 \u0e44\u0e17 \u0e44 \u0e17 \u0e17\u0e22 \u0e17 \u0e22",
    ),
    (
        "docker-東京 redis-cache 猫 alpha_beta-gamma",
        ["docker", "東京", "redis-cach", "猫", "alpha-beta-gamma"],
        ["docker", "東京", "redis-cache", "猫", "alpha-beta-gamma"],
        "docker 東京 東 京 redis-cach redis cach 猫 alpha-beta-gamma alpha beta gamma",
    ),
    (
        "jag vill att den ska fungera på servern",
        ["jag", "vill", "att", "den", "ska", "fungera", "pa", "servern"],
        ["jag", "vill", "att", "den", "ska", "fungera", "pa", "servern"],
        "jag vill att den ska fungera pa servern",
    ),
    (
        "der Server wird nicht durch die Firewall blockiert",
        ["der", "server", "wird", "nicht", "durch", "die", "firewall", "blockiert"],
        ["der", "server", "wird", "nicht", "durch", "die", "firewall", "blockiert"],
        "der server wird nicht durch die firewall blockiert",
    ),
    (
        "le serveur est dans la production avec les caches",
        ["le", "serveur", "est", "dans", "la", "production", "avec", "les", "cach"],
        ["le", "serveur", "est", "dans", "la", "production", "avec", "les", "caches"],
        "le serveur est dans la production avec les cach",
    ),
    (
        "el servidor esta en la produccion pero los datos",
        ["el", "servidor", "esta", "en", "la", "produccion", "pero", "los", "dato"],
        ["el", "servidor", "esta", "en", "la", "produccion", "pero", "los", "datos"],
        "el servidor esta en la produccion pero los dato",
    ),
]


def test_tokenize_stream_golden_multilingual() -> None:
    """Byte-identity pin for tokenizer v2's output across every pipeline
    branch — see `_STREAM_GOLDENS`. The ASCII fast path and the
    once-per-search threading are perf-only by contract; if this test
    needs regenerating, the change under review is NOT perf-only and
    needs the full schema/relevance impact analysis instead."""
    from bettermemory.search import _tokenize_unstemmed, fts_index_text

    for text, stemmed, unstemmed, fts in _STREAM_GOLDENS:
        assert tokenize(text) == stemmed, text
        assert _tokenize_unstemmed(text) == unstemmed, text
        assert fts_index_text(text) == fts, text


def test_precomputed_candidate_tokens_byte_identical() -> None:
    """The `tokens` threading through the three scorers must be a pure
    perf change: for every memory in a corpus spanning the tokenizer's
    branches (plurals, CJK, halfwidth, diacritics, stopwords, compounds)
    and every query shape (content, filler-heavy, compound-fallback,
    CJK), the precomputed path returns exactly what the recompute path
    returns — scores, matched terms, IDF maps, and avgdl alike."""
    from bettermemory.search import (
        _memory_tokens,
        _strip_stopwords,
        compute_idf,
        score_memory_bm25,
    )

    now = datetime(2026, 7, 1, tzinfo=timezone.utc)
    corpus = [
        _memory(text, scopes, created=now)
        for text, scopes in [
            ("The standups and retros moved to Tuesdays", ["projects:demo"]),
            ("docker_compose caches C++ builds for .NET 3.12.1", ["tools"]),
            ("東京オフィスは移転する 2026年に移転", ["projects:tokyo-move"]),
            ("ＧＰＵは２０２６年に交換予定 ｻｰﾊﾞｰ", ["infrastructure"]),
            ("Zürich café notes: Tjörn trip planning", ["personal-context"]),
            ("jag vill att den ska fungera på servern", ["projects:demo", "tools"]),
            ("der Server wird durch die Firewall blockiert", ["infrastructure"]),
        ]
    ]
    queries = [
        "standups zürich",
        "docker-compose caches",
        "東京 移転",
        "ｻｰﾊﾞｰ gpu",
        "vad har jag om servern",
        "firewall",
        "3.12",
    ]

    idf_plain = compute_idf(corpus)
    pre = [_memory_tokens(m) for m in corpus]
    assert compute_idf(corpus, tokens=pre) == idf_plain

    body_idf, scope_idf, avgdl = idf_plain
    for query in queries:
        query_tokens = _strip_stopwords(tokenize(query)) or tokenize(query)
        for memory, tokens in zip(corpus, pre):
            assert score_memory(memory, query_tokens, now=now) == score_memory(
                memory, query_tokens, now=now, tokens=tokens
            ), (
                query,
                memory.body,
            )
            plain = score_memory_bm25(
                memory,
                query_tokens,
                body_idf_map=body_idf,
                scope_idf_map=scope_idf,
                avgdl=avgdl,
                now=now,
            )
            threaded = score_memory_bm25(
                memory,
                query_tokens,
                body_idf_map=body_idf,
                scope_idf_map=scope_idf,
                avgdl=avgdl,
                now=now,
                tokens=tokens,
            )
            assert plain == threaded, (query, memory.body)


def test_search_tokenizes_each_candidate_once(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The perf property itself: a hybrid search runs `tokenize` exactly
    once per candidate body, once per scope entry, and once for the
    query — not once per (candidate, consumer). Pre-fix the same search
    made 6 tokenize calls per memory (body+scopes across the keyword
    scorer, compute_idf, and BM25), 88% of cumulative search time. The
    count is the cold one: a warm token cache skips the candidates
    entirely (test_token_cache.py)."""
    import bettermemory.search as search_module
    import bettermemory.search_lexicon as search_lexicon

    now = datetime(2026, 7, 1, tzinfo=timezone.utc)
    memories = [
        _memory(f"memory number {i} about docker and redis caches", created=now)
        for i in range(20)
    ]

    calls = {"n": 0}
    real_impl = search_module._tokenize_impl

    def counting(text: str, *, stem: bool) -> list[str]:
        calls["n"] += 1
        return real_impl(text, stem=stem)

    monkeypatch.setattr(search_lexicon, "_tokenize_impl", counting)
    search_module.clear_token_cache()
    hits = search(memories, "docker redis caches", mode="hybrid", now=now)
    assert hits  # the counted run must be a real, scoring search
    # 2 for the query (its tokens, and its words as typed for their other
    # spellings) + per candidate: 1 body + 1 scope (each _memory has one).
    assert calls["n"] == 2 + 2 * len(memories)


# ---------------------------------------------------------------------------
# dropped_as_route parity on the per-hit surface
# ---------------------------------------------------------------------------
#
# `memory_show` and `memory_search`'s expanded top hit ship the route-
# suppressed set inside the full report whenever their `path_drift`
# block fires. The per-hit block is rebuilt from `MemoryHit` fields
# instead, so until the hit carried the bucket, non-top-ranked hits
# silently dropped it. These pin the whole per-hit chain: search()
# threads the bucket onto the hit, the response builder folds a
# non-empty set into the emitted dict, and the emit gate stays
# unwidened (a route-only report stays invisible, matching memory_show).


def _drift_hit(**path_fields: Any) -> MemoryHit:
    """MemoryHit with fixed identity fields; path-drift lists per test."""
    now = datetime.now(timezone.utc)
    return MemoryHit(
        id=generate_ulid(),
        scopes=["tools"],
        confidence=Confidence.MEDIUM,
        snippet="body snippet",
        score=1.0,
        created=now,
        updated=now,
        **path_fields,
    )


def test_search_hit_carries_dropped_as_route_bucket(tmp_path: Path) -> None:
    """search() threads the report's suppressed set onto every hit as
    `path_drift_dropped_as_route_paths`, alongside the other per-hit
    drift lists — the field the response builder rebuilds the per-hit
    `path_drift` dict from."""
    gone = tmp_path / "deploy-notes.txt"  # never created: genuine drift
    memory = _memory(
        f"Deploy notes at `{gone}`; route `/admin/macros` serves the console."
    )
    hits = search([memory], "deploy notes console")
    assert hits and hits[0].id == memory.id
    assert hits[0].path_drift_missing_paths == [str(gone)]
    assert hits[0].path_drift_dropped_as_route_paths == ["/admin/macros"]


def test_hit_to_dict_folds_dropped_as_route_into_path_drift() -> None:
    """A firing per-hit `path_drift` block carries the suppressed set —
    the same values `memory_show` ships inside the full report."""
    hit = _drift_hit(
        path_drift_checked=1,
        path_drift_missing=1,
        path_drift_checked_paths=["/tmp/bm-gone.txt"],
        path_drift_missing_paths=["/tmp/bm-gone.txt"],
        path_drift_dropped_as_route_paths=["/admin/macros"],
    )
    now = datetime.now(timezone.utc)
    out = ResponseBuilder(stale_after_days=30).hit_to_dict(hit, now=now)
    assert out["path_drift"]["missing"] == ["/tmp/bm-gone.txt"]
    assert out["path_drift"]["dropped_as_route"] == ["/admin/macros"]


def test_hit_to_dict_omits_dropped_as_route_key_when_none_suppressed() -> None:
    """Additive contract, same as `expected_absent`: a firing block with
    no suppressed candidates keeps the pre-existing key set, so a
    consumer pinned to the `{checked, missing, verified}` shape never
    sees a surprise key."""
    hit = _drift_hit(
        path_drift_checked=1,
        path_drift_missing=1,
        path_drift_checked_paths=["/tmp/bm-gone.txt"],
        path_drift_missing_paths=["/tmp/bm-gone.txt"],
    )
    now = datetime.now(timezone.utc)
    out = ResponseBuilder(stale_after_days=30).hit_to_dict(hit, now=now)
    assert "dropped_as_route" not in out["path_drift"]


def test_route_only_hit_still_emits_no_path_drift_block() -> None:
    """Field parity, not gate widening: a hit whose ONLY non-empty
    bucket is the suppressed set emits no per-hit `path_drift` block at
    all — the same route-only invisibility `memory_show`'s gate
    produces. Pinned so the gate stays a deliberate decision instead of
    drifting silently in either direction."""
    hit = _drift_hit(
        path_drift_dropped_as_route_paths=["/admin/macros"],
    )
    now = datetime.now(timezone.utc)
    out = ResponseBuilder(stale_after_days=30).hit_to_dict(hit, now=now)
    assert "path_drift" not in out
