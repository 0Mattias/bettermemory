"""Fixtures: the write-time supersession detector
(``supersession_detect.jsonl``, ``supersession_detect_pairs.jsonl``,
``supersession_detect_unicode.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/supersession/detect.rs``. This pins
it to `supersession`'s `_one_claim_replaced`, `detect_supersession`,
`detect_supersession_in` and through them `_claims_among`, `_floor`,
`_best_first` (with `_SCORE_BATCH`), `_detect` and `_rule`, the order in
which they read a store, and what they leave in `raw_content_tokens`'
cache.

Each line after the header is one case, by ``k``:

- ``scan``: `detect_supersession(t, recs, exclude_ids=ex)` from an empty
  token cache; ``r`` the report.
- ``in``: `detect_supersession_in(store, t, exclude_ids=ex)` called ``n``
  times (default 1) on a scripted store, from an empty token cache. The
  store holds ``recs`` (``[id, body]``, what `load_all` and `bodies_of`
  answer, less the ids of ``nobody``); `digest_shares` answers None when
  ``shares`` is null, else each ``[id, claim, stamped, shared]`` as a
  `DigestShare` (``n`` 0); `digest_tokens_of` answers ``tok[id]`` where
  given, else the raw content token set of the record's body, for each
  asked id the store holds and ``gone`` does not name; `digest_memo` is
  ``memo``: ``"keep"`` holds each answer not None by key and computes
  otherwise, ``"none"`` answers None without computing. ``log`` is every
  store call in order: ``["memo", key[0], key[1] == t, sorted(key[2])]``,
  ``["shares", sorted(tokens), removed, floor bits, claims]``,
  ``["tokens", ids]``, ``["bodies", ids]``, ``["all"]``. ``r`` is each
  call's report.
- ``one``: `_one_claim_replaced` of ``ms``; ``r`` the matches kept.
- ``sweep`` (ASCII file only, one for each of `SWEEPS`): ``count`` stores
  drawn by `Lcg` (`gen_pyre_tree`) from ``seed``: per store `SWEEP_BODIES + 1`
  bodies, each ``3 + draw % 10`` words of ``words`` joined by
  ``seps[draw % len]``, given the stamp ``stamp`` when ``draw % 9 == 0``.
  The first is the new body; the rest are the records ``r00`` on. Each
  store's line is the compact JSON of ``[scan, in, log]``: the report of
  `detect_supersession` over the records, and the report and call log of
  `detect_supersession_in` over a store whose digest holds each record
  with a claim size above zero and a shared count above zero, as
  `store_digest._features` and `expanded` count them, in record order.
  ``sha256`` is the digest of the lines, each ended by a newline.

A report is ``{"el", "sup", "con"}`` or ``{"err": class, "msg": text}``;
a match is ``[memory_id, outcome, evidence, cue, new_value, old_value,
similarity bits, summary]``. ``keys`` is the token cache after the case,
least recently used first, each key named ``"@t"`` (the new body
stripped), the id of the first record whose stripped body it is, or
itself.

Bodies past ASCII go in ``_unicode``: `str.lower`, the tokenizer and the
features' patterns read the Unicode data there. No text holds a lone
surrogate.
"""

from __future__ import annotations

import hashlib
import json
import struct
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from bettermemory import search_dedup as sd
from bettermemory import supersession as sp
from bettermemory.models import Confidence, Memory, Source
from bettermemory.store_digest import DigestShare, _features, expanded

from ._common import jsonl
from .gen_pyre_tree import Lcg

STAMP = "\n\n_(consolidate --llm --from-transcript: turn 3 of (a) chat)_"
SWEEP_SEED = 20261125
SWEEP_COUNT = 5_000
SWEEP_BODIES = 20
SWEEP_WORDS = [
    *("the auth service gateway port ingress cluster deploy worker".split()),
    *("pages pipeline billing export dashboard canary release train".split()),
    *("8443 9443 8125 3.11 3.13 v2 v3 2026-07-20 2026-08-01".split()),
    *("prod-hlx-1 prod-hlx-2 workers-medium workers-large eu-west-1".split()),
    *("gateway-canary-v1 gateway-canary-v2 release-gateway".split()),
    *("PagerDuty Opsgenie Airflow Postgres Tuesday Thursday Kafka".split()),
    *("moved switched now again replaced adopted renamed raised".split()),
    *("no longer the previous used to instead of".split()),
    *("to on through via at with is was runs listens".split()),
]
#: What `change_reading` reads: dates, times, markers and the words round them.
CHANGE_WORDS = [
    *("March April Feb. May 3 17 17th 2027 2027-03-17 9:30 10:00 3pm pm noon".split()),
    *("Monday Tuesday Fridays Tue /var/log/app /srv/app db.internal api.io".split()),
    *("from from to to instead of rather than not isn't no longer was was".split()),
    *("moved postponed now replaced renamed swapped stopped using off anymore".split()),
    *("replaced deleted grew went cut -> - it they we and but the the on at".split()),
    *("launch demo standup party review host server port run team meeting".split()),
    *("product staff cache queue starts ends opens closes held signed sent".split()),
    *("Dana Priya A B Stripe Adyen Atlas 9 12 $8 $11 5432 6543 seats people".split()),
    *("two weeks until every for with by in is are been has has will".split()),
    *("reads writes file directory sends stores arrives leaves morning".split()),
    *("Dana's Ana's partners search development dev of of us it's".split()),
    *("have swimming up doubled revised 20 mg pill blue white port-host".split()),
]
SWEEP_SEPS = [" ", " ", " ", " ", " ", ", ", "; ", ". ", " (", ") "]
CHANGE_SEPS = [" "] * 14 + [", ", "; ", ": ", ". ", "\n"]
#: Each sweep's seed, stores, words and separators.
SWEEPS = [
    (SWEEP_SEED, SWEEP_COUNT, SWEEP_WORDS, SWEEP_SEPS),
    (20261224, 5_000, CHANGE_WORDS, CHANGE_SEPS),
]
#: Pairs of notes, an older and a newer, and what a reader says of them.
CHANGE_PAIRS = (
    Path(__file__).resolve().parents[1] / "fixtures" / "change_reading" / "pairs.jsonl"
)

_T = datetime(2024, 3, 1, 12, 0, 0, tzinfo=timezone.utc)


def _bits(x: float) -> str:
    return f"{struct.unpack('>Q', struct.pack('>d', x))[0]:016x}"


def _memory(rid: str, body: str) -> Memory:
    """A `Memory` with a short id: the detector reads `id` and `body`
    alone, so the model's ULID check is not run."""
    return Memory.model_construct(
        id=rid,
        created=_T,
        updated=_T,
        scopes=["global"],
        confidence=Confidence.HIGH,
        source=Source.INFERRED,
        body=body,
    )


def _match(m: sp.SupersessionMatch) -> list[Any]:
    return [
        m.memory_id,
        m.outcome,
        m.evidence,
        m.cue,
        m.new_value,
        m.old_value,
        _bits(m.similarity),
        m.summary,
    ]


def _report(call: Any) -> Any:
    try:
        r = call()
    except TypeError as e:
        return {"err": type(e).__name__, "msg": str(e)}
    return {
        "el": r.eligible,
        "sup": [_match(m) for m in r.supersedes],
        "con": [_match(m) for m in r.conflicts],
    }


def _keys(t: str, recs: list[list[str]]) -> list[str]:
    names: dict[str, str] = {}
    for rid, body in recs:
        names.setdefault(sp._strip_provenance(body), rid)
    names[sp._strip_provenance(t)] = "@t"
    return [names.get(k, k) for k in sd._RAW_TOKEN_SETS]


class _Store:
    def __init__(self, case: dict[str, Any]) -> None:
        self.case = case
        self.log: list[Any] = []
        self.held: dict[Any, Any] = {}
        self.bodies = {
            rid: body for rid, body in case["recs"] if rid not in case.get("nobody", [])
        }

    def digest_shares(
        self, tokens: Any, *, removed: bool, floor: float, claims: bool = False
    ) -> list[DigestShare] | None:
        self.log.append(["shares", sorted(tokens), removed, _bits(floor), claims])
        shares = self.case["shares"]
        if shares is None:
            return None
        return [DigestShare(i, 0, c, st, sh) for i, c, st, sh in shares]

    def digest_tokens_of(self, ids: Any) -> dict[str, frozenset[str]]:
        wanted = list(ids)
        self.log.append(["tokens", wanted])
        tok = self.case.get("tok", {})
        gone = self.case.get("gone", [])
        bodies = dict(self.case["recs"])
        out: dict[str, frozenset[str]] = {}
        for i in wanted:
            if i in gone:
                continue
            if i in tok:
                out[i] = frozenset(tok[i])
            elif i in bodies:
                out[i] = frozenset(sd._raw_content_token_set(bodies[i]))
        return out

    def bodies_of(self, ids: Any) -> dict[str, str]:
        wanted = list(ids)
        self.log.append(["bodies", wanted])
        return {i: self.bodies[i] for i in wanted if i in self.bodies}

    def digest_memo(self, key: Any, compute: Any) -> Any:
        self.log.append(["memo", key[0], key[1] == self.case["t"], sorted(key[2])])
        if self.case["memo"] == "none":
            return None
        if key in self.held:
            return self.held[key]
        answer = compute()
        if answer is not None:
            self.held[key] = answer
        return answer

    def load_all(self) -> list[Memory]:
        self.log.append(["all"])
        return [_memory(i, b) for i, b in self.case["recs"]]


def _case(c: dict[str, Any]) -> dict[str, Any]:
    sd.clear_raw_token_set_cache()
    out = dict(c)
    k = c["k"]
    ex = c.get("ex", [])
    if k == "scan":
        recs = [_memory(i, b) for i, b in c["recs"]]
        out["r"] = _report(lambda: sp.detect_supersession(c["t"], recs, exclude_ids=ex))
        out["keys"] = _keys(c["t"], c["recs"])
    elif k == "in":
        c.setdefault("memo", "keep")
        out["memo"] = c["memo"]
        store = _Store(c)
        out["r"] = [
            _report(lambda: sp.detect_supersession_in(store, c["t"], exclude_ids=ex))
            for _ in range(c.get("n", 1))
        ]
        out["log"] = store.log
        out["keys"] = _keys(c["t"], c["recs"])
    elif k == "one":
        ms = [
            sp.SupersessionMatch(
                memory_id=m[0],
                outcome=m[1],
                evidence=m[2],
                cue=m[3],
                new_value=m[4],
                old_value=m[5],
                similarity=0.5,
                summary="s",
            )
            for m in c["ms"]
        ]
        out["r"] = [[m.memory_id, m.old_value] for m in sp._one_claim_replaced(ms)]
    sd.clear_raw_token_set_cache()
    return out


# ---------------------------------------------------------------------------
# Bodies
# ---------------------------------------------------------------------------

PORT_OLD = (
    "The auth service listens on port 8443 inside the cluster; the ingress "
    "terminates TLS and forwards to that port."
)
PORT_NEW = (
    "The auth service moved to port 9443 when the sidecar was introduced; the "
    "ingress forwards to 9443 and the old port is closed."
)
PORT_SILENT = (
    "The auth service accepts traffic on port 9443 from the ingress, which "
    "forwards after terminating TLS."
)
TRAIN_OLD = (
    "The weekly release train leaves on Tuesday; anything merged after the cut "
    "waits a week."
)
TRAIN_NEW = (
    "The release train moved to Thursday so that fixes from the Monday support "
    "review make the same week's release."
)
CANARY_OLD = (
    "The api gateway canary is watched on the gateway-canary-v1 dashboard "
    "during every rollout."
)
CANARY_REPLACED = (
    "The canary dashboard was replaced by gateway-canary-v2, which adds "
    "per-region error panels."
)
CANARY_BACK = (
    "The replacement dashboard was withdrawn after its queries proved too "
    "slow; rollouts are watched on gateway-canary-v1 again."
)
INVOICE_OLD = (
    "Invoice PDFs in the billing service are rendered with wkhtmltopdf from an "
    "HTML template."
)
INVOICE_DISTRACTOR = (
    "Invoice PDFs are archived for seven years under the finance retention "
    "policy, and the archive is read-only."
)
METRICS = "The metrics sidecar is scraped on port 8125 by the cluster agent."
# Another claim about the auth service, weaker beside PORT_NEW than PORT_OLD.
EXPOSED = "The auth service exposes metrics on port 8125 to the cluster agent."
LONG = " ".join(f"The service moved to port {9000 + i}." for i in range(8))
CLUSTERS = ("alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf")


def _cluster(name: str, port: str = "8443") -> str:
    return f"The auth service listens on port {port} inside cluster {name}."


def _id(i: int) -> str:
    return f"m{i:02d}"


def _recs(*bodies: str) -> list[list[str]]:
    return [[_id(i), b] for i, b in enumerate(bodies)]


def _shares(t: str, recs: list[list[str]]) -> list[list[Any]]:
    """What a store's digest holds for `recs`: each record with a claim
    size above zero and a shared count above zero, in record order."""
    new_raw = sd.raw_content_tokens(sp._strip_provenance(t))
    asked = expanded(new_raw)
    out = []
    for rid, body in recs:
        f = _features(body)
        shared = len(asked & expanded(f.tokens))
        if f.claim > 0 and shared > 0:
            out.append([rid, f.claim, f.stamped, shared])
    return out


def _in(t: str, recs: list[list[str]], **kw: Any) -> dict[str, Any]:
    c: dict[str, Any] = {"k": "in", "t": t, "recs": recs}
    c["shares"] = kw.pop("shares", None) if "shares" in kw else _shares(t, recs)
    c.update(kw)
    return c


def _scan(t: str, recs: list[list[str]], **kw: Any) -> dict[str, Any]:
    return {"k": "scan", "t": t, "recs": recs, **kw}


def _both(t: str, recs: list[list[str]], **kw: Any) -> list[dict[str, Any]]:
    return [_scan(t, recs, **kw), _in(t, recs, **kw)]


# Cue-less, over the conflict floor, no kin and no shared context: the
# pair falls back to the first value of each side.
SILENT_A = (
    "The nightly billing export job writes parquet files for finance and "
    "escalates failures quickly toward human oncall staff such as Ledger."
)
SILENT_B = (
    "The nightly billing export job writes parquet files for finance and "
    "weekend executions pin shared agents such as Jenkins."
)
SILENT_MANY_A = (
    "The nightly billing export job writes parquet files for finance and "
    "escalates failures quickly toward human oncall staff such as hlx-pager, "
    "Ledger and Zephyr."
)
SILENT_MANY_B = (
    "The nightly billing export job writes parquet files for finance and "
    "weekend executions pin shared agents such as Bamboo, Jenkins and "
    "ci-worker."
)
# A cue over the same pair: no kin and no context, so nothing.
CUE_NO_PAIR = (
    "The nightly billing export job moved and writes parquet files for "
    "finance and escalates failures quickly toward human oncall staff such "
    "as Ledger."
)
CUE_CONTEXT = (
    "The nightly billing export job moved; it writes parquet files for "
    "finance and Ledger reads them."
)
CONTEXT_OLD = (
    "The nightly billing export job writes parquet files for finance; the "
    "Jenkins host is shared."
)
CONTEXT_NEW = (
    "The nightly billing export job writes parquet files for finance; "
    "contact Ledger about failures."
)
# Against METRICS: 0.1034 and 0.1 (the floor) with a cue, 0.1034 without,
# 0.15 (the kin floor) and 0.25 without.
FLOOR_LIST = (
    "dashboards, alert routing, tracing, logs, audits, quotas, billing, "
    "backups, exports, imports, reports, invoices, payments, refunds, "
    "orders, carts, search, email and chat"
)
FLOOR_CUE = (
    f"The metrics sidecar moved to port 9125 for {FLOOR_LIST} in staging."
).replace(", carts", "")
FLOOR_CUE_AT = f"The metrics sidecar moved to port 9125 for {FLOOR_LIST} in staging."
FLOOR_NONE = FLOOR_CUE.replace("moved to", "listens on")
FLOOR_KIN_AT = (
    "The metrics sidecar on port 9125 serves dashboards, alert routing, "
    "tracing, logs, audits, quotas, billing and backups for the fleet in "
    "staging."
)
FLOOR_KIN = "The metrics sidecar listens on port 9125 for dashboards and alert routing."
# Twelve raw tokens, a cue and a value: the crafted digest cases' body.
NEW12 = (
    "The auth service moved to port 9443 last week; the ingress now forwards "
    "there and the old port is closed."
)
PAGER_NEW = "Paging for the auth service moved to Opsgenie last week."
PAGER_A = "Paging for the auth service goes to PagerDuty."
PAGER_B = "Paging for the auth service is routed to PAGERDUTY."
PAGER_C = "Paging for the auth service goes to Pagerduty-Bridge."


# Fifty-five raw tokens. Against `_padded(11, 59)` it scores 0.112069 and
# against `_padded(10, 50)` 0.112150: both round to 0.1121, so the two are
# read by id, not by score.
NEW55 = (
    "The paging w0 moved to port 9443 last week; "
    + " ".join(f"w{i}" for i in range(1, 49))
    + "."
)


def _padded(shared: int, other: int) -> str:
    words = [f"w{i}" for i in range(shared)] + [f"zz{i}" for i in range(other)]
    return "Paging uses port 8443 for " + " ".join(words) + "."


def _filler(i: int, shared: int = 12, claim: int = 12) -> list[Any]:
    """A share whose record the digest no longer holds tokens for."""
    return [f"f{i:03d}", claim, False, shared]


# The same claim but for the value, so surely the same thing.
PORT_SURE = PORT_OLD.replace("listens on port 8443", "moved to port 9443")
# Calls the other way round tie in score with a record of the same thing.
CALLS_NEW = "The gateway now takes calls to billing on port 9443."
CALLS_TO = "The gateway takes calls to billing on port 8443."
CALLS_FROM = "The gateway takes calls from billing on port 8443."
GATEWAY_NEW = "The gateway moved from port 8443 to 9443."
GATEWAY = "The gateway listens on port 8443."
GATEWAY_ON = "The gateway on staging listens on port 8443."
GATEWAY_IN = "The gateway in production listens on port 8443."
#: A note and the stored one it may be about another thing than, or not
#: (`_surely_one`).
ROOM_PAIRS = [
    # A question, a hedge, a qualifier behind the value, a label.
    ("Did we say the gateway moved from port 8443 to 9443? ", GATEWAY),
    ("The gateway might have moved from port 8443 to 9443.", GATEWAY),
    ("The gateway moved from port 8443 to 9443 on staging.", GATEWAY),
    ("Staging: the gateway now listens on port 9443.", GATEWAY),
    # Whose it is, and which way it goes.
    ("Our gateway moved from port 8443 to 9443.", "Their gateway is on port 8443."),
    ("The door code for the way in is now 4711.", "The door code for out is 1147."),
    # What only says why.
    ("The gateway moved from port 8443 to 9443 because of the audit.", GATEWAY),
    ("Since the audit the gateway is on port 9443 instead of 8443.", GATEWAY),
    ("With the new release the gateway moved from port 8443 to 9443.", GATEWAY),
    # One more time, one more of them, one of the things given up.
    ("The gateway listens on port 9443 again.", GATEWAY),
    ("The shop now accepts PayPal.", "The shop accepts Stripe."),
    ("The gateway moved from port 8443 (staging) to 9443.", GATEWAY),
    # Joined names.
    (
        "The proxy image was renamed from auth-proxy to auth-proxy-init.",
        "The proxy image is auth-proxy.",
    ),
    ("Orders now live in the billing-db host.", "Orders live in the orders-db host."),
    (
        "Order_events is now partitioned by day instead of order_items.",
        "The order_items table is partitioned by day.",
    ),
    ("The host moved to brn-hist-tnh03.", "The host is brn-hist-tnh01."),
    # One word with two endings, and two words that start alike.
    ("The limit is 200 instead of 100 for deploy.", "The deployment limit is 100."),
    ("The limit is 200 instead of 100 for caching.", "The limit for cached is 100."),
    ("The limit is 200 instead of 100 for checks.", "The limit for checkout is 100."),
    # What the clause speaks of; one more of them, and a value of one.
    ("Server 9 now needs a reboot.", "Server 8 needs a reboot."),
    ("The Lisbon office is no longer open.", "The Porto office is open."),
    ("The gateway can now be on port 9443.", GATEWAY),
    ("The API now allows 200 calls per day.", "The API allows 100 calls per month."),
    ("The API now allows 200 calls a day.", "The API allows 100 calls a day."),
    # Which ones, by a verb or a word of change before the noun.
    ("Failed jobs are now retried 5 times.", "Jobs are retried 3 times."),
    ("The delayed jobs now run on port 9443.", "The jobs run on port 8443."),
    ("The limit for new users is now 20.", "The limit for users is 10."),
    ("The new rate limit is 20 instead of 10.", "The rate limit is 10."),
    # What the next sentence says of it, and for a while alone.
    (f"{GATEWAY_NEW} That's the staging one.", GATEWAY),
    (f"{GATEWAY_NEW} It was once on 7443.", GATEWAY),
    ("The gateway moved from port 8443 to 9443, and that is final.", GATEWAY),
    ("This week the gateway moved from port 8443 to 9443.", GATEWAY),
    ("The gateway moved from port 8443 to 9443 in summer.", GATEWAY),
    # What the stored one alone says: which one, a second thing, a hedge.
    ("The gateway moved to port 9443.", GATEWAY_ON),
    ("The back door code is now 4711.", "The door code is 1147."),
    ("The door code is now 4711.", "The back door code is 1147."),
    ("The door code is now 4711.", "The door code is 1147 unless it rains."),
    ("The review moved from 9:00 to 15:00.", "Review 9:00 and lunch at 15:00."),
    # A name that is a small word.
    ("The US gateway moved from port 8443 to 9443.", GATEWAY),
    (GATEWAY_NEW, "The gateway in the US listens on port 8443."),
    (GATEWAY_NEW, "Let us say the gateway listens on port 8443."),
    ("The US gateway moved from 8443 to 9443.", "The US gateway is on port 8443."),
    (GATEWAY_NEW, "The gateway for team A listens on port 8443."),
    (GATEWAY_NEW, "A gateway listens on port 8443."),
    # What reaches one thing more, and how far a number goes.
    ("The importer was extended to read Parquet.", "The importer reads CSV."),
    ("The importer was expanded to Node 22.", "The importer supports Node 20."),
    ("The limit was extended to 60 seconds.", "The limit is 30 seconds."),
    ("The limit was extended to $60.", "The limit is $30."),
    # The two sides of a noun.
    ("Traffic out now goes over port 9443.", "Traffic in goes over port 8443."),
    ("Traffic in now goes over port 9443.", "Traffic in goes over port 8443."),
    ("The door on now opens with code 4711.", "The door off opens with code 1147."),
    ("The door moved in to 4711.", "The door moved out to 1147."),
    # The value before, in a bracket.
    ("Gateway port: 9443 (was 8443)", "Gateway port: 8443"),
    ("Gateway ports: 9443 [were 8443]", "Gateway ports: 8443"),
    ("Gateway port: 9443, was 8443", "Gateway port: 8443"),
    ("Gateway port: 8443 (was 7443)", "Gateway port: 8443"),
    ("The API runs on Node 22 (was Node 20).", "The API runs on Node 20."),
    ("The API runs on Node 22 (was Node, 20).", "The API runs on Node 20."),
    ("Run 18 failed, run 17 was fine.", "Run 17 failed."),
    # Who does it.
    ("He now works from desk 12.", "She works from desk 14."),
    ("He now sits at desk 12.", "He sits at desk 14."),
]


def _ascii_cases() -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []
    # Every outcome path, by both entry points.
    cases += _both(PORT_NEW, _recs(PORT_OLD))
    cases += _both(TRAIN_NEW, _recs(TRAIN_OLD))
    cases += _both(PORT_SILENT, _recs(PORT_OLD))
    cases += _both(CONTEXT_NEW, _recs(CONTEXT_OLD))
    cases += _both(SILENT_A, _recs(SILENT_B))
    cases += _both(SILENT_MANY_A, _recs(SILENT_MANY_B))
    cases += _both(CUE_NO_PAIR, _recs(SILENT_B))
    cases += _both(CUE_CONTEXT, _recs(CONTEXT_OLD))
    cases += _both(CANARY_BACK, _recs(CANARY_OLD, CANARY_REPLACED))
    cases += _both(INVOICE_DISTRACTOR, _recs(INVOICE_OLD))
    # One claim replaced: the stronger, then only its old value (lowered).
    cases += _both(PORT_NEW, _recs(EXPOSED, PORT_OLD))
    cases += _both(PAGER_NEW, _recs(PAGER_A, PAGER_B, PAGER_C))
    # The floors, with and without a cue.
    for t in (FLOOR_CUE, FLOOR_CUE_AT, FLOOR_NONE, FLOOR_KIN_AT, FLOOR_KIN):
        cases += _both(t, _recs(METRICS))
    # Not claim-sized, on either side.
    cases += _both(LONG, _recs(PORT_OLD))
    cases += _both(PORT_NEW, _recs(LONG, PORT_OLD))
    cases.append(_scan(PORT_NEW, []))
    cases += _both("the and of", _recs(PORT_OLD))
    # exclude_ids.
    cases += _both(PORT_NEW, _recs(PORT_OLD, EXPOSED), ex=["m00"])
    cases += _both(PORT_NEW, _recs(PORT_OLD), ex=["m00", "m00", "zz"])
    # The caps, in each list.
    clusters = _recs(*(_cluster(n) for n in CLUSTERS))
    cases += _both(PORT_NEW, clusters)
    silent = "The auth service accepts traffic on port 9443 inside cluster zulu."
    cases += _both(silent, clusters)
    # Ties in rounded score, broken by id; one id repeated in the scan.
    tied = [["m09", PORT_OLD], ["m03", PORT_OLD], ["m05", PORT_OLD]]
    cases += _both(PORT_NEW, tied)
    cases.append(_scan(PORT_NEW, [["m01", PORT_OLD], ["m01", PORT_OLD + " "]]))
    cases += _both(NEW55, [["x1", _padded(10, 50)], ["x0", _padded(11, 59)]])
    # Stamped bodies: the new one, a stored one, both.
    cases += _both(PORT_NEW + STAMP, _recs(PORT_OLD))
    cases += _both(PORT_NEW, _recs(PORT_OLD + STAMP, EXPOSED))
    cases += _both(PORT_NEW + STAMP, _recs(_cluster("alpha") + STAMP, PORT_OLD))
    cases += _both(PORT_NEW, _recs(LONG + STAMP, PORT_OLD))
    # Tokens or a body gone; a stamped record whose body is gone.
    cases.append(_in(PORT_NEW, _recs(PORT_OLD, EXPOSED), gone=["m00"]))
    cases.append(_in(PORT_NEW, _recs(PORT_OLD, EXPOSED), nobody=["m00"]))
    cases.append(_in(PORT_NEW, _recs(PORT_OLD + STAMP, EXPOSED), nobody=["m00"]))
    # New values all in the old tokens: skipped before the body is read.
    cases.append(_in(PORT_NEW, _recs(PORT_OLD), tok={"m00": ["9443", "port", "auth"]}))
    # Old values all in the new tokens: skipped after the body is read.
    cases.append(_in(PORT_NEW, _recs(PORT_OLD), tok={"m00": ["8443", "port", "auth"]}))
    # No digest: the scan. The memo answering None: the scan, no shares.
    cases.append(_in(PORT_NEW, _recs(PORT_OLD, EXPOSED), shares=None))
    cases.append(_in(PORT_NEW, _recs(PORT_OLD), memo="none"))
    # Two claims about two subjects: nothing, whatever the cue says.
    cases += _both(PORT_NEW, _recs(METRICS))
    # The scan the fallback runs honours exclude_ids: m00 (8443) is left
    # out, so m01 (8125) is the replaced claim.
    cases.append(_in(PORT_NEW, _recs(PORT_OLD, EXPOSED), shares=None, ex=["m00"]))
    cases.append(_in(PORT_NEW, _recs(PORT_OLD, EXPOSED), memo="none", ex=["m00"]))
    # A memo hit: the second call reads nothing but the memo.
    cases.append(_in(PORT_NEW, _recs(PORT_OLD), n=2))
    cases.append(_in(PORT_NEW + STAMP, _recs(PORT_OLD), n=2, ex=["zz"]))
    cases.append(_in(PORT_NEW, _recs(PORT_OLD), shares=None, n=2))
    # A share under the floor read in the batch of one over it.
    cases.append(
        _in(
            NEW12,
            [["a", PORT_OLD], ["b", PORT_OLD]],
            shares=[["a", 13, False, 12], ["b", 13, False, 1]],
        )
    )
    # The ceiling: `a` scores 5/12, the 65th share's bound is 5/12 and
    # rounds up, so `a` is handed on only after that share is read.
    a_tok = ["auth", "servic", "ingress", "port", "forward", "8443"]
    a_tok += [f"zz{i}" for i in range(7)]
    fill = [_filler(i) for i in range(63)]
    cases.append(
        _in(
            NEW12,
            [["a", PORT_OLD]],
            tok={"a": a_tok},
            shares=[*fill, ["a", 13, False, 12], ["b", 12, False, 5]],
        )
    )
    # The same with the 65th bound under the score's rounding: handed on
    # before the second batch is read.
    cases.append(
        _in(
            NEW12,
            [["a", PORT_OLD]],
            tok={"a": a_tok},
            shares=[*fill, ["a", 13, False, 12], ["b", 13, False, 4]],
        )
    )
    # Bounds that tie: 65 and 129 shares, the order of the shares kept.
    fill65 = [_filler(i, 12 if i % 3 else 11) for i in range(64)]
    cases.append(
        _in(
            NEW12,
            [["a", PORT_OLD]],
            shares=[*fill65[:30], ["a", 12, False, 11], *fill65[30:]],
        )
    )
    fill129 = [_filler(i, (12, 11, 10)[i % 3]) for i in range(128)]
    cases.append(
        _in(
            NEW12,
            [["a", PORT_OLD]],
            shares=[*fill129[:100], ["a", 12, False, 10], *fill129[100:]],
        )
    )
    # The cap reached in the first batch: the second is never read.
    six = _recs(*(_cluster(n) for n in CLUSTERS[:6]))
    tail = [_filler(i, 3, 12) for i in range(64)]
    cases.append(_in(PORT_NEW, six, shares=[*_shares(PORT_NEW, six), *tail]))
    cases.append(_in(silent, six, shares=[*_shares(silent, six), *tail]))
    # A repeated id: in one batch with equal tokens the heap compares the
    # records' body readers (TypeError); in two batches it never does.
    cases.append(_in(PORT_NEW, _recs(PORT_OLD), shares=[["m00", 9, False, 5]] * 2))
    cases.append(
        _in(
            PORT_NEW,
            _recs(PORT_OLD),
            shares=[["m00", 9, False, 5], *fill[:63], ["m00", 9, False, 2]],
        )
    )
    # A repeated id, stamped and not, both at the containment ceiling
    # (0.575): the heap orders the two by their token sets, the proper
    # subset first, whichever was pushed first. The subset's old value is
    # 8443, the superset's 7443 (its first kin pair), so the order shows
    # in which one the write keeps. The unstamped share's body is read
    # through `bodies_of`, stamp and all.
    sub_body = (
        "The auth service listens on port 8443 and 7443 last week; the "
        "ingress now forwards there, old port closed, alpha beta gamma delta."
    )
    sup_body = sub_body + STAMP
    sub_tok = sorted(sd._raw_content_token_set(sub_body) - {"7443"})
    for order in ((False, True), (True, False)):
        cases.append(
            _in(
                NEW12,
                [["d", sup_body]],
                tok={"d": sub_tok},
                shares=[["d", 20, st, 11] for st in order],
            )
        )
    # The same id with token sets of one size, neither a subset of the
    # other, at one score: the heap finds them unordered and keeps them in
    # the order pushed, so the first share's value is the replaced one.
    level = sorted((set(sd._raw_content_token_set(sub_body)) - {"7443"}) | {"zzq"})
    for order in ((False, True), (True, False)):
        cases.append(
            _in(
                NEW12,
                [["d", sup_body]],
                tok={"d": level},
                shares=[["d", 20, st, 11] for st in order],
            )
        )
    # The same two behind a record popped first (`a`, read and skipped:
    # its tokens hold every new value) and before a weaker one (`e`): on
    # that pop `_siftup` moves up the right child of an unordered pair, so
    # the stamped share (7443) is read before the unstamped one (8443).
    x_tok = ["9443", "auth", "servic", "port", *(f"zz{i}" for i in range(10))]
    cases.append(
        _in(
            NEW12,
            [["d", sup_body]],
            tok={"a": sorted(sd._raw_content_token_set(NEW12)), "d": level, "e": x_tok},
            shares=[
                ["a", 20, False, 11],
                ["d", 20, False, 11],
                ["d", 20, True, 11],
                ["e", 20, False, 11],
            ],
        )
    )
    # The same id at scores that round alike (0.112069 unstamped, 0.112150
    # stamped): the lower raw score pops first whichever was pushed first,
    # so 8443 is the replaced value and 7443 is dropped.
    near = [f"w{i}" for i in range(10)] + [f"zz{i}" for i in range(49)]
    near_body = "Paging uses port 8443 and 7443 for " + " ".join(near) + "." + STAMP
    near_tok = ["8443", "paging", "port", "use"]
    near_tok += [f"w{i}" for i in range(11)] + [f"zz{i}" for i in range(59)]
    for order in ((False, True), (True, False)):
        cases.append(
            _in(
                NEW55,
                [["d", near_body]],
                tok={"d": sorted(near_tok)},
                shares=[["d", 63, st, 13] for st in order],
            )
        )
    # An unstamped share whose stored body carries a stamp: `bodies_of`'s
    # body is read whole, so the summary of a short claim holds the stamp.
    short = "The auth service listens on port 8443 inside the cluster."
    cases.append(
        _in(
            NEW12,
            [["d", short + STAMP]],
            tok={"d": sorted(sd._raw_content_token_set(short))},
            shares=[["d", 9, False, 6]],
        )
    )
    # One claim replaced, directly.
    cases.append({"k": "one", "ms": []})
    cases.append(
        {
            "k": "one",
            "ms": [
                ["a", "supersedes", "kin", "moved", "9443", "PagerDuty"],
                ["b", "supersedes", "kin", "moved", "9443", "pagerduty"],
                ["c", "supersedes", "kin", "moved", "9443", "8443"],
                ["d", "supersedes", "kin", "moved", "9443", "PAGERDUTY"],
            ],
        }
    )
    # Sure of one thing, and the cap reached by it before the second batch.
    cases += _both(PORT_SURE, _recs(PORT_OLD))
    same = _recs(*[PORT_OLD] * 6)
    cases.append(_in(PORT_SURE, same, shares=[*_shares(PORT_SURE, same), *tail]))
    # A pair in doubt does not stand in for the sure one behind it, but the
    # 64th ends the walk.
    for doubts in (1, 63, 64):
        cases += _both(CALLS_NEW, _recs(*[CALLS_FROM] * doubts, CALLS_TO))
    # Claims that carry the value given up and say more: none is linked, and
    # they are filed beside a link to the one that says no more.
    cases += _both(GATEWAY_NEW, _recs(GATEWAY_ON, GATEWAY_IN))
    cases += _both(GATEWAY_NEW, _recs(GATEWAY_ON, "The staging gateway is on 8443."))
    cases += _both(GATEWAY_NEW, _recs(GATEWAY_ON, GATEWAY, GATEWAY_IN))
    # Beside a link, the ones in doubt that hold the value given up are
    # filed, and one that holds another value is not.
    other = CALLS_FROM.replace("8443", "8125")
    cases += _both(CALLS_NEW, _recs(other, CALLS_FROM, CALLS_TO))
    cases += _both(CALLS_NEW, _recs(*[CALLS_FROM] * 6, CALLS_TO))
    cases += [_scan(new, _recs(old)) for new, old in ROOM_PAIRS]
    cases += [_sweep(*sweep) for sweep in SWEEPS]
    return cases


def _pair_cases() -> list[dict[str, Any]]:
    """A write beside one stored record, for each pair of notes."""
    rows = CHANGE_PAIRS.read_text(encoding="utf-8").splitlines()
    pairs = [json.loads(row) for row in rows]
    return [
        _scan(pair["new"], _recs(pair["old"]))
        for pair in pairs
        if (pair["new"] + pair["old"]).isascii()
    ]


def _unicode_cases() -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []
    old = "Paging for the auth service goes through café-crème today."
    new = "Paging for the auth service moved to café-noir last week."
    cases += _both(new, _recs(old))
    # The replaced value lowered by str.lower: final sigma and dotted I.
    cases += _both(
        "Paging for the auth service moved to ΟΔΟΣ-new last week.",
        _recs(
            "Paging for the auth service goes through ΟΔΟΣ-old today.",
            "Paging for the auth service is sent through οδος-old today.",
            "Paging for the auth service is sent through οδοσ-old today.",
        ),
    )
    cases += _both(
        "Paging for the auth service moved to İstanbul-new last week.",
        _recs(
            "Paging for the auth service goes through İstanbul-old today.",
            "Paging for the auth service is sent through i̇stanbul-old today.",
        ),
    )
    # Ids and values ordered by code point.
    ids = [["é1", old], ["z1", old], ["\U0001f600", old], ["Z1", old]]
    cases += _both(new, ids)
    cases += _both(
        "The nightly billing export job writes parquet files for finance; "
        "escalations page élan-x and zeta-x oncall directly.",
        _recs(
            "The nightly billing export job writes parquet files for finance; "
            "weekend runs use ünder-y and alpha-y agents exclusively."
        ),
    )
    # Marks, arrows and capitals past ASCII round a date and a name.
    launch = "The product launch is on March 3."
    for body in (
        "The product launch moved from \u201cMarch 3\u201d to \u2018March 17\u2019.",
        "The product launch was moved: March 3\u2192March 17.",
        "The product launch \u2014 now March 17 \u2013 is not March 3.",
        "The\u00a0product launch moved\u2003to March\u00a017.",
    ):
        cases += _both(body, _recs(launch))
    cases += _both(
        "The site lead changed from \u00d6sten to \u00c9lodie.",
        _recs("The site lead is \u00d6sten.", "The site cook is \u00d6sten."),
    )
    cases += _both(
        "Dana\u2019s sister moved from Lisbon to Porto.",
        _recs("Dana lives in Lisbon.", "Dana\u2019s sister lives in Lisbon."),
    )
    # Two spellings of one word, counted in code points: letters of two bytes
    # that the tokenizer keeps, and a digit that is no letter; a question
    # before spaces.
    for new, old in (
        ("caf\u00e9ing", "caf\u00e9ed"),
        ("\u00f8\u00e6", "\u00f8\u00e6al"),
        ("\u00f8\u00e6\u00f8", "\u00f8\u00e6\u00f8al"),
        ("\u00f8\u00e6\u00f8\u00b2", "\u00f8\u00e6\u00f8\u00b2al"),
        ("\u00f8\u00e6\u00f8ion", "\u00f8\u00e6\u00f8ed"),
        ("\u00f8\u00e6\u00f8\u00f8ion", "\u00f8\u00e6\u00f8\u00f8ed"),
    ):
        cases.append(
            _scan(
                f"The limit is 200 instead of 100 for {new}.",
                _recs(f"The limit for {old} is 100."),
            )
        )
    cases.append(_scan(GATEWAY_NEW[:-1] + "\u2003?\u00a0", _recs(GATEWAY)))
    # Whitespace and digits past ASCII.
    cases += _both(
        "The auth service moved to port ٩٤٤٣ last week.",
        _recs("The auth service listens on port ٨٤٤٣ inside the cluster."),
    )
    return cases


def sweep_stores(
    seed: int, count: int, words: list[str], seps: list[str]
) -> list[list[str]]:
    lcg = Lcg(seed)
    stores = []
    for _ in range(count):
        bodies = []
        for _ in range(SWEEP_BODIES + 1):
            n = 3 + lcg.draw() % 10
            parts = [words[lcg.draw() % len(words)]]
            for _ in range(n - 1):
                parts.append(seps[lcg.draw() % len(seps)])
                parts.append(words[lcg.draw() % len(words)])
            body = "".join(parts)
            if lcg.draw() % 9 == 0:
                body += STAMP
            bodies.append(body)
        stores.append(bodies)
    return stores


def _sweep(seed: int, count: int, words: list[str], seps: list[str]) -> dict[str, Any]:
    digest = hashlib.sha256()
    for bodies in sweep_stores(seed, count, words, seps):
        t, olds = bodies[0], bodies[1:]
        recs = [[f"r{i:02d}", b] for i, b in enumerate(olds)]
        scan = _case(_scan(t, recs))["r"]
        got = _case(_in(t, recs))
        line = [_compact(scan), _compact(got["r"][0]), got["log"]]
        text = json.dumps(line, separators=(",", ":"), ensure_ascii=True)
        digest.update(text.encode("ascii") + b"\n")
    return {
        "k": "sweep",
        "seed": seed,
        "count": count,
        "bodies": SWEEP_BODIES,
        "words": words,
        "seps": seps,
        "stamp": STAMP,
        "sha256": digest.hexdigest(),
    }


def _compact(r: dict[str, Any]) -> list[Any]:
    return [r["el"], r["sup"], r["con"]]


def _file(name: str, cases: list[dict[str, Any]]) -> bytes:
    lines = [c if c["k"] == "sweep" else _case(c) for c in cases]
    header = {
        "fixture": name,
        "cases": len(lines),
        "batch": sp._SCORE_BATCH,
        "cap": sp.MAX_LINKS_PER_WRITE,
        "floors": [
            _bits(sp.MIN_JACCARD),
            _bits(sp.MIN_CONFLICT_JACCARD),
            _bits(sp.MIN_CONFLICT_KIN_JACCARD),
        ],
        "context": sp.MIN_CONTEXT_SHARED,
        "stamp": STAMP,
    }
    return jsonl([header, *lines])


def generate() -> dict[str, bytes]:
    return {"supersession_detect.jsonl": _file("supersession_detect", _ascii_cases())}


def generate_pairs() -> dict[str, bytes]:
    return {
        "supersession_detect_pairs.jsonl": _file(
            "supersession_detect_pairs", _pair_cases()
        )
    }


def generate_unicode() -> dict[str, bytes]:
    return {
        "supersession_detect_unicode.jsonl": _file(
            "supersession_detect_unicode", _unicode_cases()
        )
    }
