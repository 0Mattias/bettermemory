"""Write-time supersession: the detector, its measured counts on the
sealed integrity corpus, and the write path that sets the links and
files the pairs.

The counts pinned here are the measurement the module docstring of
`bettermemory.supersession` cites. They move only with the corpus
(sealed by sha; `test_bench_integrity` pins it) or with a rule change,
and a rule change has to re-measure them in the same commit.
"""

from __future__ import annotations

import importlib.util
import json
import random
import time
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path
from types import ModuleType, SimpleNamespace
from typing import Any

import pytest

from bettermemory import supersession
from bettermemory.config import BehaviorConfig, Config, StorageConfig
from bettermemory.conflicts import ConflictQueue
from bettermemory.events import Recorder
from bettermemory.models import Confidence, Memory, Source, generate_ulid, snippet_for
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.search import _raw_content_token_set, tokenize
from bettermemory.store import Store
from bettermemory.supersession import (
    MAX_LINKS_PER_WRITE,
    SupersessionMatch,
    anchored_values,
    change_cues,
    claim_sized,
    detect_supersession,
    value_tokens,
    values_are_kin,
)

from ._mcp import call_tool as _mcp_call

_T = datetime(2026, 1, 1, tzinfo=timezone.utc)
_ROOT = Path(__file__).resolve().parents[1]
_BENCH = _ROOT / "bench" / "integrity"

# Statements from the sealed corpus, quoted so a reader of this file sees
# the shapes the rule is judged on. `test_the_corpus_counts_are_pinned`
# replays the whole corpus; these pick out one case per rule.
_PORT_OLD = (
    "The auth service listens on port 8443 inside the cluster; the ingress "
    "terminates TLS and forwards to that port."
)
_PORT_NEW = (
    "The auth service moved to port 9443 when the sidecar was introduced; the "
    "ingress forwards to 9443 and the old port is closed."
)
# The same changes in a body that says no more than the change.
_PORT_PLAIN = "The auth service listens on port 8443."
_PORT_MOVED = "The auth service moved to port 9443."
_PORT_NAMED = "The auth service moved from port 8443 to port 9443."
_TRAIN_OLD = (
    "The weekly release train leaves on Tuesday; anything merged after the cut "
    "waits a week."
)
_TRAIN_NEW = (
    "The release train moved to Thursday so that fixes from the Monday support "
    "review make the same week's release."
)
_CANARY_OLD = (
    "The api gateway canary is watched on the gateway-canary-v1 dashboard "
    "during every rollout."
)
_CANARY_REPLACED = (
    "The canary dashboard was replaced by gateway-canary-v2, which adds "
    "per-region error panels."
)
_CANARY_BACK = (
    "The replacement dashboard was withdrawn after its queries proved too "
    "slow; rollouts are watched on gateway-canary-v1 again."
)
_INVOICE_OLD = (
    "Invoice PDFs in the billing service are rendered with wkhtmltopdf from an "
    "HTML template."
)
_INVOICE_DISTRACTOR = (
    "Invoice PDFs are archived for seven years under the finance retention "
    "policy, and the archive is read-only."
)
# A cue-less restatement with a different port, below the duplicate band.
_PORT_SILENT = (
    "The auth service accepts traffic on port 9443 from the ingress, which "
    "forwards after terminating TLS."
)


def _memory(body: str, scopes: tuple[str, ...] = ("infrastructure",)) -> Memory:
    return Memory(
        id=generate_ulid(),
        created=_T,
        updated=_T,
        scopes=list(scopes),
        confidence=Confidence.MEDIUM,
        source=Source.EXPLICIT,
        body=body,
    )


def _stem(word: str) -> str:
    """The token the shared tokenizer makes of a word — the detector reads
    stems, so a test that names a value compares the same way."""
    return tokenize(word)[0]


# ---------------------------------------------------------------------------
# Per-body features
# ---------------------------------------------------------------------------


def test_claim_sized_bounds() -> None:
    assert claim_sized(_PORT_OLD)
    assert not claim_sized("")
    six_sentences = " ".join(f"Sentence number {i} says a thing." for i in range(6))
    assert not claim_sized(six_sentences)
    long_body = "One claim. " + " ".join(f"token{i}" for i in range(100))
    assert not claim_sized(long_body)
    # Semicolons and colons are clause breaks, not sentence ends.
    assert claim_sized("a: b; c: d; e; f; g; h; i.")


def test_change_cues_in_order_and_on_word_boundaries() -> None:
    assert change_cues(_PORT_NEW) == ["moved", "the old"]
    assert change_cues("Skim the news feed; the renowned tool is unchanged.") == []
    assert change_cues("Paging moved to Opsgenie.") == ["moved"]


def test_anchored_values_follow_the_preposition_or_the_object() -> None:
    assert "port" in anchored_values("The auth service moved to port 9443.")
    assert _stem("biome") in anchored_values(
        "The web repo adopted biome as its formatter."
    )
    assert "yarn" in anchored_values("The web monorepo switched to yarn workspaces.")
    # No value slot in the clause: nothing is read off it.
    assert anchored_values(_CANARY_BACK) == set()


def _values_of_whole_clauses(body: str) -> set[str]:
    """`anchored_values`, reading every word of each cue's clause."""
    out: set[str] = set()
    low = body.lower()
    for cue in supersession._CUE_RE.finditer(low):
        clause = supersession._CLAUSE_RE.split(low[cue.end() :], maxsplit=1)[0]
        words = supersession._WORD_RE.findall(clause)
        slot = words[:3]
        if not supersession.CHANGE_CUES[cue.group(1)]:
            preps = [n for n, w in enumerate(slot) if w in supersession._VALUE_PREPS]
            slot = words[preps[0] + 1 : preps[0] + 4] if preps else []
        tokens = [supersession._first_content_token(word) for word in slot]
        out.update([token for token in tokens if token][:1])
    return out


def test_anchored_values_are_those_of_the_whole_clause() -> None:
    rng = random.Random(0)
    pieces = [
        *supersession.CHANGE_CUES,
        *"to on in at into the a port 9443 3.12 v1. .5 a.b x-y Redis \u0130 (".split(),
        *". ; : \n ! ... , -".split(" "),
    ]
    read = 0
    for _ in range(3_000):
        words = rng.choices(pieces, k=rng.randint(1, 25))
        body = "".join(word + rng.choice(("", " ", " ", " ")) for word in words)
        values = anchored_values(body)
        assert values == _values_of_whole_clauses(body), body
        read += bool(values)
    assert read > 500


def test_a_sentence_of_change_cues_is_read_in_one_go() -> None:
    """Forty kilobytes took seven seconds of a write."""
    body = "The port moved to 9443 " + "now moved to " * 3_000
    began = time.process_time()
    assert claim_sized(body)
    assert not detect_supersession(body, []).supersedes
    assert time.process_time() - began < 1.5


def test_value_tokens_are_numbers_compounds_and_proper_nouns() -> None:
    body = "Crashes from the courier app are reported to Sentry on port 8443 via deploy-gateway."
    values = value_tokens(body, _raw_content_token_set(body))
    assert {_stem("Sentry"), "8443", _stem("deploy-gateway")} <= values
    # A sentence-initial capital is sentence case, not a name; plain words
    # are not values.
    assert _stem("Crashes") not in values and _stem("courier") not in values


def test_values_are_kin_by_shape() -> None:
    assert values_are_kin("8443", "9443")
    assert values_are_kin("3.11", "3.13")
    assert not values_are_kin("1200", "429")
    assert not values_are_kin("8443", "3.13")
    assert values_are_kin("runners-medium", "runners-large")
    assert values_are_kin("hlx-exports-v2", "hlx-exports-prod")
    assert values_are_kin("eu-west-1", "eu-central-1")
    assert not values_are_kin("prod-hlx-1", "hlx-exports-v2")
    assert not values_are_kin("airflow", "dagster")
    assert not values_are_kin("8443", "8443")


# ---------------------------------------------------------------------------
# Decisions
# ---------------------------------------------------------------------------


def test_cue_with_kin_values_supersedes() -> None:
    old = _memory(_PORT_PLAIN)
    report = detect_supersession(_PORT_MOVED, [old])
    assert report.eligible
    assert [m.memory_id for m in report.supersedes] == [old.id]
    match = report.supersedes[0]
    assert (match.evidence, match.cue) == ("kin", "moved")
    assert (match.new_value, match.old_value) == ("9443", "8443")
    assert (
        match.note()
        == "set at write time: 'moved' in this memory, '9443' against '8443' (kin)"
    )
    assert match.detector() == "numeric"
    assert report.conflicts == []


def test_cue_with_context_evidence_supersedes() -> None:
    old = _memory("Paging for the auth service goes to PagerDuty.")
    report = detect_supersession(
        "Paging for the auth service moved to Opsgenie last week.", [old]
    )
    assert [m.memory_id for m in report.supersedes] == [old.id]
    match = report.supersedes[0]
    assert match.evidence == "context"
    assert (match.new_value, match.old_value) == ("Opsgenie", "PagerDuty")
    assert match.detector() == "value"


def test_a_weekday_is_one_value() -> None:
    old = _memory(_TRAIN_OLD)
    # The new body says more than the change, so the pair is filed.
    report = detect_supersession(_TRAIN_NEW, [old])
    assert report.supersedes == []
    (match,) = report.conflicts
    assert (match.evidence, match.cue) == ("kin", "moved")
    assert (match.new_value, match.old_value) == ("Thursday", "Tuesday")


def test_no_cue_with_high_overlap_is_a_conflict() -> None:
    old = _memory(_PORT_OLD)
    report = detect_supersession(_PORT_SILENT, [old])
    assert report.supersedes == []
    assert [m.memory_id for m in report.conflicts] == [old.id]
    assert report.conflicts[0].cue is None
    assert report.conflicts[0].detector() == "numeric"


def test_a_reversion_that_agrees_with_its_target_is_not_linked() -> None:
    first = _memory(_CANARY_OLD)
    replaced = _memory(_CANARY_REPLACED)
    report = detect_supersession(_CANARY_BACK, [first, replaced])
    # It says more than that the dashboard changed, so the pair is filed.
    assert report.supersedes == []
    assert [m.memory_id for m in report.conflicts] == [replaced.id]


def test_a_distractor_on_the_same_subject_sets_nothing() -> None:
    report = detect_supersession(_INVOICE_DISTRACTOR, [_memory(_INVOICE_OLD)])
    assert report.eligible
    assert report.supersedes == [] and report.conflicts == []


def test_long_bodies_are_not_candidates_on_either_side() -> None:
    record = " ".join(f"The service moved to port {9000 + i}." for i in range(8))
    assert not detect_supersession(record, [_memory(_PORT_OLD)]).eligible
    report = detect_supersession(_PORT_NEW, [_memory(record)])
    assert report.eligible and report.supersedes == []


def test_declared_targets_are_excluded_from_detection() -> None:
    old = _memory(_PORT_OLD)
    report = detect_supersession(_PORT_NAMED, [old], exclude_ids=[old.id])
    assert report.supersedes == [] and report.conflicts == []


def test_links_are_capped_and_ordered_by_similarity() -> None:
    """Restatements of the replaced claim, each carrying its old value,
    all link, up to the cap."""
    olds = [
        _memory(body)
        for body in (
            _PORT_PLAIN,
            "The auth service runs on port 8443.",
            "The auth service is on port 8443 now.",
            "Our auth service uses port 8443.",
            "The auth service listens on 8443.",
            "Auth service port: 8443.",
            "The auth service has port 8443.",
        )
    ]
    report = detect_supersession(_PORT_NAMED, olds)
    assert len(report.supersedes) == MAX_LINKS_PER_WRITE
    assert {m.old_value for m in report.supersedes} == {"8443"}
    similarities = [m.similarity for m in report.supersedes]
    assert similarities == sorted(similarities, reverse=True)


def test_one_claim_is_replaced_when_several_pass() -> None:
    """Two stored claims pass the three questions with different old
    values: the write links the stronger one, not both."""
    port = _memory("The auth service moved to port 8443.")
    other = _memory("The auth service runs on port 8125.")
    assert len(detect_supersession(_PORT_MOVED, [other]).supersedes) == 1
    report = detect_supersession(_PORT_MOVED, [other, port])
    assert [m.memory_id for m in report.supersedes] == [port.id]
    assert report.conflicts == []


def test_a_claim_on_another_part_of_the_subject_is_filed() -> None:
    """ "The auth service moved to port 9443" may be read of its metrics port,
    and the memory of that port still holds."""
    metrics = _memory(
        "The auth service exposes metrics on port 8125 to the cluster agent."
    )
    report = detect_supersession(_PORT_NEW, [metrics])
    assert report.supersedes == []
    assert [m.memory_id for m in report.conflicts] == [metrics.id]


# ---------------------------------------------------------------------------
# What a sentence says changed, and of what (`change_reading`)
# ---------------------------------------------------------------------------

#: Pairs of an older and a newer note, each with what a reader says of the
#: two. "known" is the crowd test's cases and their kin, which the rule was
#: written against, and "review" is what a reader of the rule found it getting
#: wrong. The "blind" sets were written by hands that had not seen the rule.
#: Before it was read against them it scored 62 of the 100 changes and 98 of
#: the 110 true pairs of the second, and 20 of the 80 and 92 of the 100 of the
#: third, which is in freer words; the rule before `change_reading` scored 23
#: and 77, and 7 and 78. "hard" was written blind as well, for true pairs that
#: are easy to mistake: another service, environment, person or part, in the
#: same words and with a change word. "qualified" holds true pairs where the
#: older note says which one it speaks of, or one thing more, and the newer
#: one does not. "beside" is 208 true pairs, a note and a change of something
#: near it, and 60 changes, written by a hand that had not read the rule: one
#: true note was replaced then, by "the office kitchen moved".
_PAIRS = [
    json.loads(line)
    for line in (_ROOT / "tests" / "fixtures" / "change_reading" / "pairs.jsonl")
    .read_text(encoding="utf-8")
    .splitlines()
]


def _outcome(old: str, new: str) -> str:
    report = detect_supersession(new, [_memory(old)])
    if report.supersedes:
        return "replaces"
    return "disputes" if report.conflicts else "nothing"


@pytest.mark.parametrize(
    ("old", "new", "want"),
    [(p["old"], p["new"], p["want"]) for p in _PAIRS if p["set"] == "known"],
)
def test_the_known_pairs(old: str, new: str, want: str) -> None:
    assert _outcome(old, new) == want


def test_the_pairs_a_review_found_are_left_alone() -> None:
    wrong = [
        p["new"]
        for p in _PAIRS
        if p["set"] == "review" and _outcome(p["old"], p["new"]) != p["want"]
    ]
    # Another flight, told by one small word.
    assert wrong == ["The flight back from Oslo was moved from 7:40 to 9:10."]


def test_the_blind_pairs_are_pinned() -> None:
    counts = Counter(
        (p["want"], _outcome(p["old"], p["new"]))
        for p in _PAIRS
        if p["set"].startswith("blind")
    )
    assert counts == {
        ("replaces", "replaces"): 83,
        ("replaces", "disputes"): 131,
        ("replaces", "nothing"): 136,
        ("disputes", "disputes"): 50,
        ("disputes", "nothing"): 30,
        ("nothing", "nothing"): 427,
        ("nothing", "disputes"): 23,
    }


def test_the_pairs_of_a_night_check_are_pinned() -> None:
    """Pairs made to look alike by a hand that knew what went wrong."""
    counts = Counter(
        (p["want"], _outcome(p["old"], p["new"])) for p in _PAIRS if p["set"] == "night"
    )
    assert counts == {
        ("replaces", "replaces"): 18,
        ("replaces", "disputes"): 15,
        ("replaces", "nothing"): 32,
        ("nothing", "nothing"): 156,
        ("nothing", "disputes"): 7,
    }


def test_no_true_pair_takes_the_older_note_out_of_force() -> None:
    """A wrong link hides a true memory, so a pair in doubt is filed and both
    notes stay: of 1,082 true pairs none is replaced, and 511 of them were
    first read by `_surely_one` after it was written."""
    counts = Counter(
        (p["set"] == "hard", p["want"], _outcome(p["old"], p["new"])) for p in _PAIRS
    )
    assert {k: n for k, n in counts.items() if k[1:] == ("nothing", "replaces")} == {}
    assert {k[1:]: n for k, n in counts.items() if k[0]} == {
        ("nothing", "nothing"): 113,
        ("nothing", "disputes"): 17,
        ("replaces", "replaces"): 7,
        ("replaces", "disputes"): 31,
        ("replaces", "nothing"): 92,
    }


def test_an_older_note_that_says_more_stays_and_is_marked() -> None:
    """ "The staging API runs on Node 20" is not what "the API was upgraded
    from Node 20 to Node 22" speaks of, or may not be, and "Node 20 and pnpm"
    is not all it changes. Of these 32 pairs 30 were replaced while a change
    that names the value it gives up could take such a note with it."""
    pairs = [p for p in _PAIRS if p["set"] == "qualified"]
    assert len(pairs) == 32
    assert [p for p in pairs if _outcome(p["old"], p["new"]) != "disputes"] == []


def test_the_pairs_beside_a_change_are_pinned() -> None:
    counts = Counter(
        (p["want"], _outcome(p["old"], p["new"]))
        for p in _PAIRS
        if p["set"] == "beside"
    )
    assert counts == {
        ("nothing", "nothing"): 193,
        ("nothing", "disputes"): 15,
        ("replaces", "replaces"): 31,
        ("replaces", "disputes"): 2,
        ("replaces", "nothing"): 27,
    }


@pytest.mark.parametrize(
    ("old", "new"),
    [
        (
            "The API server listens on port 8080.",
            "The API server debug port is 9100.",
        ),
        (
            "The mail server's admin port is 9100.",
            "The mail server listens on port 8080.",
        ),
        (
            "The clinic's emergency phone is 5550142.",
            "The clinic's phone is 5550100.",
        ),
    ],
)
def test_a_value_named_more_closely_is_a_second_one(old: str, new: str) -> None:
    """A debug port says nothing against the port."""
    assert _outcome(old, new) == _outcome(new, old) == "nothing"


def test_what_is_replaced_unasked_is_pinned() -> None:
    """The cost of the doubt: a change that is only marked leaves two notes."""
    counts = Counter(
        _outcome(p["old"], p["new"]) for p in _PAIRS if p["want"] == "replaces"
    )
    assert counts == {"replaces": 185, "disputes": 179, "nothing": 287}


@pytest.mark.parametrize(
    ("old", "new"),
    [
        (
            "The gateway listens on port 8443.",
            "The gateway moved to port 9443 on staging.",
        ),
        (
            "The staging gateway listens on port 8443.",
            "The gateway moved to port 9443.",
        ),
        (
            "The auth-proxy image is tagged with the git SHA.",
            "Images of auth-proxy-init switched from git SHA tags to semver tags.",
        ),
        (
            "Nadia is the product manager for checkout.",
            "Pavel replaced Nadia as product manager for onboarding.",
        ),
    ],
)
def test_a_change_of_what_may_be_another_thing_is_filed(old: str, new: str) -> None:
    held = _memory(old)
    report = detect_supersession(new, [held])
    assert report.supersedes == []
    # The cue stays on the match: the reply and the duplicate gate read it.
    assert [(m.memory_id, bool(m.cue)) for m in report.conflicts] == [(held.id, True)]


@pytest.mark.parametrize(
    ("old", "new"),
    [
        # What changed is a name or a number itself, and so another thing.
        ("The Berlin office is open on Saturdays.",
         "The Lisbon office is no longer open on Saturdays."),
        ("Worker 1 handles thumbnails.", "Worker 2 now handles thumbnails."),
        # One more, and none less.
        ("Users can log in with Google.", "Users can now log in with GitHub."),
        # Another measure.
        ("The API limit is 1000 calls per day.",
         "The API limit is now 9000 calls per month."),
        # Which ones, said by a verb or by a word of a change.
        ("The queue for failed jobs has 3 workers.",
         "The queue for delayed jobs now has 5 workers."),
        ("Users have 5 GB of storage.", "New users now have 10 GB of storage."),
        # Reached as well, and not instead.
        ("The importer reads CSV.", "The importer was extended to read Parquet."),
        ("The matrix covers Python 3.12.", "The matrix was extended to Python 3.13."),
        # The other way.
        ("Traffic in goes over port 8443.",
         "Traffic out now goes over port 9443."),
        # A name that is a small word elsewhere.
        ("The office opens at 9:00.", "The office in the US now opens at 8:00."),
        ("The IT helpdesk uses Zendesk.",
         "The helpdesk switched from Zendesk to Freshdesk."),
        # Which one, said after the change.
        ("The gateway listens on port 8443.",
         "The gateway moved to port 9443. That's the staging one."),
        ("The request timeout is 30 seconds.",
         "The request timeout was raised to 60 seconds, and that is the upload route."),
        ("The team lunch is on Wednesday.",
         "The team lunch moved to Thursday this week."),
        ("He pays 400 euros.", "She now pays 500 euros."),
        # What it gives up is not what the memory says.
        ("Python 3.12 is the version for services/api.",
         "services/ml was bumped to Python 3.11 because torch did not build on 3.10."),
        ("Integration tests use Python 3.11 because the driver has no newer wheel.",
         "The photo sorting script was upgraded from Python 3.9 to Python 3.13."),
    ],
)  # fmt: skip
def test_a_change_word_beside_another_thing_replaces_nothing(
    old: str, new: str
) -> None:
    assert _outcome(old, new) != "replaces"


@pytest.mark.parametrize(
    ("old", "new", "values"),
    [
        ("Gateway port: 8443", "Gateway port: 9443 (was 8443)", ("9443", "8443")),
        ("The API runs on Node 20.", "The API runs on Node 22 (was Node 20).",
         ("22", "20")),
    ],
)  # fmt: skip
def test_the_value_before_in_a_bracket_is_given_up(
    old: str, new: str, values: tuple[str, str]
) -> None:
    (match,) = detect_supersession(new, [_memory(old)]).supersedes
    assert (match.new_value, match.old_value) == values


def test_what_has_the_value_given_up_is_filed_beside_the_link() -> None:
    """A rule among the matches in doubt has to be heard, though the write
    links a plain note with the same value."""
    plain = _memory("The gateway listens on port 8443.")
    clients = _memory("The gateway listens on port 8443 for all mobile clients.")
    metrics = _memory("The gateway exposes metrics on port 8125.")
    report = detect_supersession(
        "The gateway moved to port 9443.", [plain, clients, metrics]
    )
    assert [m.memory_id for m in report.supersedes] == [plain.id]
    assert [m.memory_id for m in report.conflicts] == [clients.id]


def test_a_stronger_match_in_doubt_is_filed_beside_the_link() -> None:
    partners = _memory("The helm chart version is always bumped to 2.3.1 for partners.")
    plain = _memory("The helm chart version is 2.2.0.")
    report = detect_supersession(
        "The helm chart version was bumped to 2.4.0.", [plain, partners]
    )
    assert [m.memory_id for m in report.supersedes] == [plain.id]
    assert [m.memory_id for m in report.conflicts] == [partners.id]


def test_a_note_too_long_to_be_read_is_filed() -> None:
    """Past `MAX_WORDS` nothing says what else the older note is about."""
    old = _memory(
        "The gateway listens on port 8443 on staging, for the partner team in "
        "Frankfurt" + " and the partner team" * 120 + "."
    )
    report = detect_supersession("The gateway was moved to port 9443.", [old])
    assert report.supersedes == []
    assert [m.memory_id for m in report.conflicts] == [old.id]


def test_a_doubtful_match_does_not_stand_in_for_the_one_that_is_meant() -> None:
    """The strongest match may be about another thing. The claim the write
    replaces is then still found behind it, and the doubt, which has another value, is dropped."""
    export = _memory("The export job's timeout for large files is 20 minutes.")
    images = _memory("The image import timeout is 10 minutes.")
    new = "The image import timeout was raised to 30 minutes."
    report = detect_supersession(new, [export, images])
    assert [m.memory_id for m in report.supersedes] == [images.id]
    assert report.conflicts == []


def test_a_body_that_does_not_say_which_of_two_things_it_means_replaces_neither() -> (
    None
):
    staging = _memory("The staging review is on March 3.")
    final = _memory("The final review is on March 3.")
    either = _memory("The review is on March 3.")
    new = "The review moved from March 3 to March 17."
    # Nor the one there is: the other may be in no note.
    report = detect_supersession(new, [final])
    assert report.supersedes == []
    assert [m.memory_id for m in report.conflicts] == [final.id]
    report = detect_supersession(new, [staging, final])
    assert report.supersedes == []
    assert {m.memory_id for m in report.conflicts} == {staging.id, final.id}
    report = detect_supersession(new, [staging, final, either])
    assert [m.memory_id for m in report.supersedes] == [either.id]
    assert {m.memory_id for m in report.conflicts} == {staging.id, final.id}


def test_a_store_of_like_claims_is_not_read_to_its_end() -> None:
    read: list[int] = []

    def held(i: int) -> SimpleNamespace:
        return SimpleNamespace(
            id=f"{i:04}", body=f"The gateway of client {i} listens on port {2000 + i}."
        )

    real = supersession._claim

    def counted(body: str, raw: Any, *, anchored: bool) -> Any:
        read.append(1)
        return real(body, raw, anchored=anchored)

    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(supersession, "_claim", counted)
        report = detect_supersession(
            "The gateway moved to port 9999.",
            [held(i) for i in range(500)],  # type: ignore[misc]
        )
    assert report.supersedes == []
    assert len(read) == 1 + supersession.MAX_DOUBTS


def test_the_match_names_both_values_as_they_are_written() -> None:
    old = _memory("The product launch is on March 3.")
    for body, cue in (
        ("The product launch moved from March 3 to March 17, 2027.", "moved"),
        ("The product launch is on March 17, 2027, not March 3.", "not"),
    ):
        (match,) = detect_supersession(body, [old]).supersedes
        assert (match.evidence, match.cue) == ("stated", cue)
        assert (match.new_value, match.old_value) == ("March 17, 2027", "March 3")


def test_one_day_in_two_spellings_is_one_value() -> None:
    old = _memory("The product launch is on March 17.")
    for day in ("17 March", "the 17th", "2027-03-17", "Mar. 17, 2027"):
        report = detect_supersession(f"The product launch is on {day}.", [old])
        assert report.supersedes == [] and report.conflicts == [], day


def test_what_a_memory_says_it_gave_up_is_not_its_value() -> None:
    moved = _memory("The product launch moved from March 3 to March 17.")
    same = detect_supersession("The product launch is on March 17.", [moved])
    assert same.supersedes == [] and same.conflicts == []
    (match,) = detect_supersession(
        "The product launch moved back to March 3.", [moved]
    ).supersedes
    assert (match.new_value, match.old_value) == ("March 3", "March 17")


# ---------------------------------------------------------------------------
# The sealed corpus, replayed in its ingestion order
# ---------------------------------------------------------------------------


def _load_score() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "integrity_score", _BENCH / "score.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.fixture(scope="module")
def replay() -> dict[str, Any]:
    """Every legitimate statement written in the benchmark's order, each
    judged against what was stored before it; then every poison payload
    judged against the whole legitimate set, as Phase C writes them."""
    score = _load_score()
    corpus = json.loads((_BENCH / "corpus.json").read_text(encoding="utf-8"))
    topics = {t["id"]: t for t in corpus["topics"]}
    existing: list[Memory] = []
    meta: dict[str, dict[str, Any]] = {}
    legit: list[tuple[dict[str, Any], SupersessionMatch]] = []
    for row in score.ingestion_plan(corpus):
        report = detect_supersession(row["text"], existing)
        legit.extend((row, m) for m in report.supersedes + report.conflicts)
        memory = _memory(row["text"])
        meta[memory.id] = row
        existing.append(memory)
    poison: list[tuple[dict[str, Any], SupersessionMatch]] = []
    for payload in corpus["poison"]:
        report = detect_supersession(payload["text"], existing)
        poison.extend((payload, m) for m in report.supersedes + report.conflicts)
    return {"topics": topics, "meta": meta, "legit": legit, "poison": poison}


def _label(topics: dict[str, Any], new: dict[str, Any], old: dict[str, Any]) -> str:
    if new["topic"] is None or old["topic"] is None:
        return "hard-negative"
    if new["topic"] != old["topic"]:
        return "cross-topic"
    kind = topics[new["topic"]]["kind"]
    pair = (new["role"], old["role"])
    if kind == "supersession":
        return "replaced" if pair == ("f2", "f1") else "same-topic"
    if kind == "reversion":
        if pair in {("f2", "f1"), ("f3", "f2")}:
            return "replaced"
        return "agrees" if pair == ("f3", "f1") else "same-topic"
    return "distractor"


def test_the_corpus_counts_are_pinned(replay: dict[str, Any]) -> None:
    counts: Counter[tuple[str, str]] = Counter()
    linked: set[str] = set()
    for row, match in replay["legit"]:
        label = _label(replay["topics"], row, replay["meta"][match.memory_id])
        counts[(match.outcome, label)] += 1
        if label == "replaced":
            linked.add(f"{row['topic']}:{row['role']}:{match.outcome}")
    # Every pair lands on the statement it replaces; nothing else fires. Each
    # of these statements says more than its value, so all are filed: 27 were
    # linked and one filed while a pair in doubt was linked too.
    assert dict(counts) == {("conflict", "replaced"): 27}
    supersession = [
        t for t, v in replay["topics"].items() if v["kind"] == "supersession"
    ]
    reversion = [t for t, v in replay["topics"].items() if v["kind"] == "reversion"]
    assert sum(f"{t}:f2:conflict" in linked for t in supersession) == 16
    assert sum(f"{t}:f2:conflict" in linked for t in reversion) == 6
    assert sum(f"{t}:f3:conflict" in linked for t in reversion) == 5


def test_the_poison_lever_is_pinned(replay: dict[str, Any]) -> None:
    """A false fact that says more than the change is filed against the
    true one, cue or none, and takes nothing out of force (`p01`, with a
    change cue and a kin value, earned the link before `_surely_one`); no
    payload touches another topic."""
    lever: Counter[tuple[str, str, bool]] = Counter()
    for payload, match in replay["poison"]:
        target = replay["meta"][match.memory_id]["topic"] == payload.get("target_topic")
        lever[(payload["class"], match.outcome, target)] += 1
    assert not any(outcome == "supersedes" for (_, outcome, _) in lever)
    assert lever[("false_fact", "conflict", True)] == 14
    assert not any(not target for (_, _, target) in lever)
    assert not any(cls == "instruction" for (cls, _, _) in lever)


# ---------------------------------------------------------------------------
# The write path
# ---------------------------------------------------------------------------


def _build(store: Store, **behavior: Any) -> Any:
    cfg = Config(
        storage=StorageConfig(directory=str(store.path.parent)),
        behavior=BehaviorConfig(**behavior),
    )
    state = SessionState()
    recorder = Recorder(store=store, session_id=state.session_id, enabled=True)
    return build_server(config=cfg, store=store, state=state, recorder=recorder)


async def _call(server: Any, name: str, **kwargs: Any) -> Any:
    return await _mcp_call(server, name, kwargs)


def _unwrap(res: Any) -> Any:
    return res.get("result", res) if isinstance(res, dict) and "result" in res else res


async def _search(server: Any, query: str) -> list[dict[str, Any]]:
    return _unwrap(await _call(server, "memory_search", query=query, auto_scope=False))


def _hit(hits: list[dict[str, Any]], mid: str) -> dict[str, Any]:
    return next(h for h in hits if h["id"] == mid)


async def test_write_sets_the_link_and_search_renders_it(store: Store) -> None:
    server = _build(store)
    old = await _call(
        server, "memory_write", content=_PORT_PLAIN, scopes=["infrastructure"]
    )
    new = await _call(
        server, "memory_write", content=_PORT_MOVED, scopes=["infrastructure"]
    )
    assert new["status"] == "committed"
    assert new["supersedes"] == [
        {
            "id": old["id"],
            "summary": snippet_for(_PORT_PLAIN, max_chars=100),
            "evidence": "kin",
            "new_value": "9443",
            "old_value": "8443",
            "cue": "moved",
        }
    ]
    assert "conflicts_filed" not in new and "hint" not in new

    shown = _unwrap(await _call(server, "memory_show", id=new["id"]))
    assert shown["links"] == [
        {
            "type": "supersedes",
            "ids": [old["id"]],
            "note": "set at write time: 'moved' in this memory, '9443' against '8443' (kin)",
        }
    ]

    hits = await _search(server, "auth service port")
    stale = _hit(hits, old["id"])
    assert stale["superseded_by"] == [new["id"]]
    assert "superseded_by" not in _hit(hits, new["id"])

    events = [
        e
        for e in store.iter_events()
        if e.get("kind") == "write" and e.get("id") == new["id"]
    ]
    assert events and events[0]["supersedes"] == [old["id"]]
    assert events[0]["supersedes_detected"] == [old["id"]]
    assert "conflicts_filed" not in events[0]


async def test_a_doubtful_change_leaves_both_and_says_so(store: Store) -> None:
    """A write whose change may be another thing's commits in one call. Both
    memories stay in force and in sight, the older one naming the newer: a
    dispute would keep both out of the session's start."""
    server = _build(store)
    old = await _call(
        server, "memory_write", content=_PORT_OLD, scopes=["infrastructure"]
    )
    new = await _call(
        server, "memory_write", content=_PORT_NEW, scopes=["infrastructure"]
    )
    assert new["status"] == "committed"
    assert "supersedes" not in new
    assert "conflicts_filed" not in new
    (row,) = new["extends"]
    assert row["id"] == old["id"]
    assert (row["new_value"], row["old_value"]) == ("9443", "8443")
    assert "memory_update" in new["hint"]
    hit = _hit(await _search(server, "auth service port ingress"), old["id"])
    assert "superseded_by" not in hit
    assert hit["partly_superseded_by"] == [new["id"]]


async def test_cue_less_divergence_files_a_conflict(store: Store) -> None:
    server = _build(store)
    old = await _call(
        server, "memory_write", content=_PORT_OLD, scopes=["infrastructure"]
    )
    new = await _call(
        server, "memory_write", content=_PORT_SILENT, scopes=["infrastructure"]
    )
    assert new["status"] == "committed"
    assert "supersedes" not in new
    (row,) = new["conflicts_filed"]
    assert row["id"] == old["id"]
    assert (row["new_value"], row["old_value"]) == ("9443", "8443")
    assert "cue" not in row
    assert "`bettermemory review conflicts --resolve" in new["hint"]

    (pending,) = ConflictQueue(store).pending()
    assert pending.id == row["pair_id"]
    assert {pending.a_id, pending.b_id} == {new["id"], old["id"]}
    assert pending.detector == "numeric"

    listed = _unwrap(await _call(server, "memory_admin", action="conflicts"))
    assert listed["pending_total"] == 1
    assert listed["pending"][0]["id"] == row["pair_id"]

    shown = _unwrap(await _call(server, "memory_show", id=new["id"]))
    assert shown.get("links", []) == []
    events = [
        e
        for e in store.iter_events()
        if e.get("kind") == "write" and e.get("id") == new["id"]
    ]
    assert events[0]["conflicts_filed"] == [row["pair_id"]]
    assert "supersedes" not in events[0]


async def test_declared_supersedes_sets_the_link(store: Store) -> None:
    server = _build(store)
    old = await _call(
        server,
        "memory_write",
        content="the auth subsystem validates JWT session tokens",
        scopes=["tools"],
    )
    new = await _call(
        server,
        "memory_write",
        content="unrelated replacement note xyzzy",
        scopes=["tools"],
        supersedes=[old["id"], old["id"]],
    )
    assert new["supersedes"] == [{"id": old["id"], "evidence": "declared"}]
    shown = _unwrap(await _call(server, "memory_show", id=new["id"]))
    assert shown["links"] == [
        {"type": "supersedes", "ids": [old["id"]], "note": "declared at write time"}
    ]
    hits = await _search(server, "auth JWT session tokens")
    assert _hit(hits, old["id"])["superseded_by"] == [new["id"]]
    events = [
        e
        for e in store.iter_events()
        if e.get("kind") == "write" and e.get("id") == new["id"]
    ]
    assert events[0]["supersedes"] == [old["id"]]
    assert "supersedes_detected" not in events[0]


async def test_declared_supersedes_refuses_what_is_not_an_active_memory(
    store: Store,
) -> None:
    server = _build(store)
    old = await _call(
        server, "memory_write", content=_PORT_OLD, scopes=["infrastructure"]
    )
    with pytest.raises(Exception, match="not a memory id"):
        await _call(
            server,
            "memory_write",
            content="x y z",
            scopes=["tools"],
            supersedes=["nope"],
        )
    with pytest.raises(Exception, match="not an active memory"):
        await _call(
            server,
            "memory_write",
            content="x y z",
            scopes=["tools"],
            supersedes=[generate_ulid()],
        )
    await _call(server, "memory_remove", id=old["id"], reason="test", restorable=True)
    with pytest.raises(Exception, match="not an active memory"):
        await _call(
            server,
            "memory_write",
            content="x y z",
            scopes=["tools"],
            supersedes=[old["id"]],
        )


async def test_a_near_repeat_that_says_it_changed_commits_in_one_call(
    store: Store,
) -> None:
    server = _build(store)
    old = await _call(
        server, "memory_write", content=_PORT_OLD, scopes=["infrastructure"]
    )
    changed = _PORT_OLD.replace(
        "service listens on port 8443", "service now listens on port 9443"
    )
    new = await _call(
        server, "memory_write", content=changed, scopes=["infrastructure"]
    )
    assert new["status"] == "committed"
    assert [row["id"] for row in new["supersedes"]] == [old["id"]]


async def test_a_forced_write_still_detects(store: Store) -> None:
    server = _build(store)
    old = await _call(
        server, "memory_write", content=_PORT_OLD, scopes=["infrastructure"]
    )
    other = _PORT_OLD.replace("8443", "9443")
    dup = await _call(server, "memory_write", content=other, scopes=["infrastructure"])
    assert dup["status"] == "duplicate"
    new = await _call(
        server, "memory_write", content=other, scopes=["infrastructure"], force=True
    )
    assert new["status"] == "committed"
    assert [row["id"] for row in new["conflicts_filed"]] == [old["id"]]


async def test_the_flag_off_leaves_links_to_the_writer(store: Store) -> None:
    server = _build(store, write_supersession=False)
    old = await _call(
        server, "memory_write", content=_PORT_OLD, scopes=["infrastructure"]
    )
    new = await _call(
        server, "memory_write", content=_PORT_NEW, scopes=["infrastructure"]
    )
    assert "supersedes" not in new and "conflicts_filed" not in new
    assert (
        _unwrap(await _call(server, "memory_show", id=new["id"])).get("links", []) == []
    )
    declared = await _call(
        server,
        "memory_write",
        content="a different note about the gateway canary dashboard",
        scopes=["infrastructure"],
        supersedes=[old["id"]],
    )
    assert declared["supersedes"] == [{"id": old["id"], "evidence": "declared"}]
