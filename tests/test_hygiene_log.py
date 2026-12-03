"""Log hygiene (8.0.2): what reaches the event log.

Query redaction reads the write gate's own detector list
(`credentials.secret_spans`), so a `gho_`, `sk-proj-`, `sk_live_`,
`xoxb-` or `AIza` token no longer survives in a log preview, the five
legacy patterns keep their markers, and a query with no secret shape is
byte-for-byte what it was. Ported from 9.0's tests/test_hygiene_log.py
(the query-redaction half).

Fixture note: secret-SHAPED fixtures are assembled from fragments via
`_shaped(...)` so the complete token literal never appears in source (see
tests/test_credentials.py).
"""

from __future__ import annotations

import hashlib
import itertools
import json
from pathlib import Path
from typing import Any

import pytest

from bettermemory import credentials, events
from bettermemory.credentials import find_credential_markers, secret_spans
from bettermemory.events import Recorder, iter_events, redact_query

from .test_credentials import (
    _ANTHROPIC,
    _ASIA,
    _AWS,
    _GITHUB,
    _GITHUB_PAT,
    _GOOGLE,
    _JWT,
    _OPENAI,
    _PEM_HEADER,
    _SENDGRID,
    _SLACK,
    _STRIPE,
    _VAULT,
)


def _shaped(*parts: str) -> str:
    """Join fragments into a secret-shaped value with no scannable literal."""
    return "".join(parts)


# The shapes the five legacy patterns never knew, each with what the
# second pass leaves of it and a run of its body that must not reach the
# log.
_GHO = _shaped("gho_", "1234567890abcdefABCDEF1234567890abcd")
_GHS = _shaped("ghs_", "abcdefABCDEF1234567890abcdefABCD1234")
_SK_PROJ = _shaped("sk-proj-", "AbCdEfGh1234IjKlMnOp5678QrStUv")
_ASSIGNMENT = _shaped("password=", "Hunter2Abc9XyZ12Q")
_URI = _shaped("postgres://deploy:", "S3cretPassw0rdXy", "@db.internal/app")

_NEW_SHAPES: tuple[tuple[str, str, str], ...] = (
    (_GHO, "[REDACTED:github-token]", _GHO[4:20]),
    (_GHS, "[REDACTED:github-token]", _GHS[4:20]),
    (_SK_PROJ, "[REDACTED:openai-anthropic-key]", _SK_PROJ[8:24]),
    (_STRIPE, "[REDACTED:stripe-key]", _STRIPE[8:24]),
    (_SLACK, "[REDACTED:slack-token]", _SLACK[5:20]),
    (_GOOGLE, "[REDACTED:google-api-key]", _GOOGLE[4:20]),
    # The generic rule's span is the value: the keyword stays readable.
    (_ASSIGNMENT, "password=[REDACTED:generic-secret-assignment]", "Hunter2Abc9"),
)

# One body per detector the write gate knows, keyed by the kind it fires
# as. `test_every_detector_has_a_redaction_fixture` keeps the list whole,
# so a detector added later is redacted from the log's previews and this
# file says so.
_BY_KIND: dict[str, str] = {
    "aws-access-key-id": f"the key {_AWS} and {_ASIA} for the deploy",
    "openai-anthropic-key": f"the keys {_OPENAI} and {_ANTHROPIC} and {_SK_PROJ}",
    "stripe-key": f"billing uses {_STRIPE} in prod",
    "github-token": f"tokens {_GITHUB} {_GHO} {_GHS} {_GITHUB_PAT}",
    "slack-token": f"the bot posts with {_SLACK} daily",
    "google-api-key": f"maps load with {_GOOGLE} today",
    "sendgrid-api-key": f"mail goes out with {_SENDGRID} now",
    "vault-token": f"vault login {_VAULT} first",
    "private-key-pem": f"{_PEM_HEADER}\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSj\n",
    "jwt": f"the session cookie is {_JWT} here",
    "generic-secret-assignment": f"in .env set {_ASSIGNMENT} for the app",
    "connection-uri-password": f"DATABASE_URL={_URI} on staging",
}


def _legacy_redaction(text: str) -> dict[str, Any]:
    """`redact_query` as it was before the second pass: the five legacy
    patterns, then the hash, the preview and the length."""
    stripped = text
    for pattern, replacement in events._SECRET_PATTERNS:
        stripped = pattern.sub(replacement, stripped)
    digest = hashlib.sha256(stripped.encode("utf-8", errors="replace")).hexdigest()
    return {"hash": digest[:16], "preview": stripped[:32], "len": len(text)}


@pytest.mark.parametrize(("secret", "stripped", "body_run"), _NEW_SHAPES)
def test_a_shape_the_legacy_patterns_missed_leaves_no_trace_in_the_preview(
    secret: str, stripped: str, body_run: str
) -> None:
    query = f"{secret} where is this used"
    assert events._strip_known_secrets(query) == f"{stripped} where is this used"
    redacted = redact_query(query)
    assert redacted["preview"] == f"{stripped} where is this used"[:32]
    assert body_run not in redacted["preview"]
    assert redacted["len"] == len(query), "len stays the pre-strip length"
    # The hash is taken on the stripped text, so the secret's bytes do not
    # feed it.
    digest = hashlib.sha256(f"{stripped} where is this used".encode()).hexdigest()
    assert redacted["hash"] == digest[:16]


def test_many_spans_are_spliced_as_one_at_a_time_would_splice_them() -> None:
    """The second pass joins its pieces once; the text is what splicing
    each span right to left into a fresh copy gives."""
    text = " ".join([_GHO, "and", _STRIPE, "then", _ASSIGNMENT, _SLACK, "."] * 40)
    spans = secret_spans(text)
    assert len(spans) == 160
    expected = text
    for start, end, kind in reversed(spans):
        expected = f"{expected[:start]}[REDACTED:{kind}]{expected[end:]}"
    assert events._strip_known_secrets(text) == expected


def test_two_secrets_of_one_shape_hash_alike() -> None:
    other = _shaped("gho_", "zyxwvu9876543210ZYXWVU9876543210zyxw")
    assert (
        redact_query(f"rotate {_GHO} now")["hash"]
        == (redact_query(f"rotate {other} now")["hash"])
    )


@pytest.mark.parametrize(
    ("secret", "marker"),
    [
        (_ANTHROPIC, "[REDACTED:anthropic-key]"),
        (_OPENAI, "[REDACTED:openai-key]"),
        (_GITHUB, "[REDACTED:github-token]"),
        (_GITHUB_PAT, "[REDACTED:github-pat]"),
        (_AWS, "[REDACTED:aws-access-key]"),
        # Wider than the detectors: a masked run and an all-lowercase body
        # are no secret to the write gate, and the log still strips them.
        (_shaped("AKIA", "X" * 16), "[REDACTED:aws-access-key]"),
        (_shaped("sk-", "abcdefghijklmnopqrstuvwx"), "[REDACTED:openai-key]"),
    ],
)
def test_the_legacy_patterns_keep_their_markers(secret: str, marker: str) -> None:
    query = f"where is {secret} kept"
    assert redact_query(query) == _legacy_redaction(query)
    assert marker in events._strip_known_secrets(query)


@pytest.mark.parametrize(
    "query",
    [
        "",
        "kubernetes networking",
        "how is the password rotation policy enforced",
        "api_key defaults to None in the client",
        "where does the deploy token live",
        "sk-image-processing-toolkit-v3 build flags",
        "postgres://user:password@localhost/db is the docs example",
        "the password was rotated 2026-01-15T00:30:00Z",
        "ünïcödé query with émojis 🧪 and CJK 記憶",
        "x" * 400,
    ],
)
def test_a_query_with_no_secret_shape_is_byte_for_byte_unchanged(query: str) -> None:
    """No pass strips anything, so the row is what an unredacted hash and
    a plain slice would give: same hash, preview and length as before the
    second pass existed."""
    digest = hashlib.sha256(query.encode("utf-8", errors="replace")).hexdigest()
    expected = {"hash": digest[:16], "preview": query[:32], "len": len(query)}
    assert redact_query(query) == expected
    assert redact_query(query) == _legacy_redaction(query)


def test_every_detector_has_a_redaction_fixture() -> None:
    kinds = {kind for kind, _ in credentials._PREFIXED_DETECTORS}
    kinds |= {"generic-secret-assignment", "connection-uri-password"}
    assert set(_BY_KIND) == kinds


@pytest.mark.parametrize("kind", sorted(_BY_KIND))
def test_nothing_the_write_gate_detects_survives_redaction(kind: str) -> None:
    """The property the shared list buys: whatever a detector fires on in
    a query, the redacted text holds no span any detector still sees."""
    text = _BY_KIND[kind]
    assert kind in {hit.kind for hit in find_credential_markers(text)}
    stripped = events._strip_known_secrets(text)
    assert secret_spans(stripped) == []
    assert find_credential_markers(stripped) == []


def test_secret_spans_are_disjoint_sorted_and_named_by_kind() -> None:
    text = f"api_key = {_AWS} then {_GHO} then {_SLACK}"
    spans = secret_spans(text)
    assert [kind for _, _, kind in spans] == [
        "aws-access-key-id",
        "github-token",
        "slack-token",
    ]
    for (_, end, _), (start, _, _) in itertools.pairwise(spans):
        assert end <= start
    assert secret_spans("nothing to see here") == []


def test_a_recorded_row_carries_no_new_shape_secret(tmp_path: Path) -> None:
    rec = Recorder(root=tmp_path, session_id="sess_a")
    rec.record(
        "search",
        query=f"{_GHO} which repo",
        probe_query=f"{_STRIPE} is the billing key",
    )
    line = rec.path.read_text(encoding="utf-8")
    assert _GHO not in line and _GHO[4:20] not in line
    assert _STRIPE not in line and _STRIPE[8:24] not in line
    (row,) = list(iter_events(tmp_path))
    assert row["query"]["preview"].startswith("[REDACTED:github-token]")
    assert row["probe_query"]["preview"].startswith("[REDACTED:stripe-key]")
    assert json.loads(line)["query"] == row["query"]
