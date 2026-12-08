"""Fixtures: `capture`'s bar, instruction, tokens, body hash, batch
vocabulary and log-row readers (``capture_batch.jsonl``,
``capture_batch_unicode.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/capture_batch``. This pins it to
`capture`'s `CAPTURE_RULES`, `INSTRUCTION_MAX_CHARS`, `MAX_PROMPT_TIMES`,
`_SETUP_NOTE`, `_scopes_line`, `in_session_instruction`, `SOURCE_PREFIX`,
`TOKEN_BYTES`, `_TOKEN_RE`, `mint_token`, `token_of`, `body_hash`,
`BATCH_TTL`, the mode, outcome, joined-by and rule-name constants, the
three errors, `Batch.expired`, and `_batch_of`, `_close_of` and
`_member_of` over `_payload`, `_stamp`, `_int`, `_str` and `_id_lists`.

Two files, one JSON object per line, keys sorted, ASCII. The first line
of each is the header (``{"k": "consts", ...}`` or ``{"k": "unicode",
...}``) with the count of the lines after it. Every other line is one of:

- ``{"k": "scopes", "s", "o"}``: `_scopes_line(s)`;
- ``{"k": "instr", "token", "since", "scopes", "times", "compacted",
  "o"}``: `in_session_instruction` with those arguments (``since`` null
  for None);
- ``{"k": "longest", ...arguments, "n", "sha"}``: the instruction for the
  longest arguments the daemon passes: its length (at most
  `INSTRUCTION_MAX_CHARS`) and the SHA-256 of its UTF-8;
- ``{"k": "sweep", "seed", "count", "sha", "max_len"}``: ``count``
  argument sets drawn by `_sweep_args` from a splitmix64 seeded with
  ``seed``; each instruction hashed in order as ``"%d:%s\\n" % (len(o),
  o)`` in UTF-8, and the longest instruction's length;
- ``{"k": "mint", "b", "o"}``: `mint_token()` with `secrets.token_bytes`
  giving the bytes ``b`` (hex);
- ``{"k": "token_of", "s", "o"}``: `token_of(s)`, ``o`` null for None;
- ``{"k": "is_token", "t", "o"}``: `_TOKEN_RE.fullmatch(t) is not None`;
- ``{"k": "body_hash", "t", "o"}``: `body_hash(t)`, or
  ``"UnicodeEncodeError"`` (an outcome row: the class, not its message);
- ``{"k": "expired", "ts", "now", "o"}``: `Batch.expired(now)` of the
  batch a ``capture_open`` row stamped ``ts`` opened; ``now`` is read by
  `datetime.fromisoformat`; ``o`` a bool or ``"TypeError"``;
- ``{"k": "batch" | "close" | "member", "seq", "ts", "payload", "o"}``:
  `_batch_of`, `_close_of` or `_member_of` of the `LogRow` with that
  seq, ts and payload; ``o`` null for None, else the record's fields:
  texts by name (null for None), ints as decimal text, datetimes by
  `isoformat()`, `relations_pending` as ``[[key, [ids]], ...]`` and
  `review` by `_common.neutral`;
- ``{"k": "blocks", "count", "sha"}`` (Unicode-gated): every block of 256
  code points from U+0000 to U+10FFFF without the surrogates, each as
  the text of its code points each followed by ``a``, hashed in order as
  ``"%x:%s\\n" % (first code point, body_hash(text))``.

A text is written through `_common.text_field` (``name`` or
``name_cps``). Timestamps here use only forms every supported CPython
release reads alike: the recorder's ``...Z``, ``+00:00`` and ``+HH:MM``
offsets, naive, and plainly malformed text. ``capture_batch.jsonl``
holds ASCII, U+00A0, U+3000, U+00DF, U+00E9, U+00C9 and lone
surrogates, whose `str.isspace` and case folding no Unicode version has
changed, so it is not gated; ``capture_batch_unicode.jsonl`` holds the
other code points and the block sweep.
"""

from __future__ import annotations

import hashlib
from datetime import datetime
from typing import Any
from unittest import mock

from bettermemory import capture
from bettermemory.log import LogRow

from ._common import jsonl, neutral, text_field

SEED = 20261208
SWEEP = 2000
MASK = (1 << 64) - 1


class _Mix:
    """splitmix64, each draw reduced below `n`."""

    def __init__(self, seed: int) -> None:
        self.state = seed

    def below(self, n: int) -> int:
        self.state = (self.state + 0x9E3779B97F4A7C15) & MASK
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK
        return (z ^ (z >> 31)) % n


_TOKENS = ("0123456789abcdef", " pad ", "", "a b", '"q"')
_SINCES = (None, "", " ", "2026-10-12T09:00:00.000000Z")
_SCOPES = (
    "",
    " ",
    "projects:x",
    'projects:"q"',
    "projects:" + "x" * 200,
    "y" * 200,
    "scope\xe9",
)
_HEX = "0123456789abcdef"


def _sweep_args(mix: _Mix) -> dict[str, Any]:
    """One argument set, drawn in this order: the token's kind (one of
    `_TOKENS`, or a fifth kind: 16 drawn hex digits), the since, the scope
    count (0 to 3) and each scope, the time count (0 to 30) and each time
    (kind 0: "", kind 1: a minute drawn below 60, kind 2: a fixed stamp),
    and compacted."""
    kind = mix.below(len(_TOKENS) + 1)
    if kind == len(_TOKENS):
        token = "".join(_HEX[mix.below(16)] for _ in range(16))
    else:
        token = _TOKENS[kind]
    since = _SINCES[mix.below(len(_SINCES))]
    scopes = [_SCOPES[mix.below(len(_SCOPES))] for _ in range(mix.below(4))]
    times = []
    for _ in range(mix.below(31)):
        t = mix.below(3)
        if t == 0:
            times.append("")
        elif t == 1:
            times.append("2026-10-12T09:%02d:00Z" % mix.below(60))
        else:
            times.append("2026-10-12T09:00:00.000000Z")
    compacted = mix.below(2) == 1
    return {
        "token": token,
        "since": since,
        "scopes": scopes,
        "prompt_times": times,
        "compacted": compacted,
    }


def _instruction(args: dict[str, Any]) -> str:
    return capture.in_session_instruction(**args)


def _sweep() -> dict[str, Any]:
    mix = _Mix(SEED)
    digest = hashlib.sha256()
    longest = 0
    for _ in range(SWEEP):
        out = _instruction(_sweep_args(mix))
        longest = max(longest, len(out))
        digest.update(f"{len(out)}:{out}\n".encode())
    assert longest <= capture.INSTRUCTION_MAX_CHARS
    return {
        "k": "sweep",
        "seed": SEED,
        "count": SWEEP,
        "sha": digest.hexdigest(),
        "max_len": longest,
    }


def _instr_row(
    token: str,
    since: str | None,
    scopes: list[str],
    times: list[str] | None = None,
    compacted: bool = False,
) -> dict[str, Any]:
    out = capture.in_session_instruction(
        token=token,
        since=since,
        scopes=scopes,
        prompt_times=times or [],
        compacted=compacted,
    )
    return {
        "k": "instr",
        "token": token,
        "since": since,
        "scopes": scopes,
        "times": times or [],
        "compacted": compacted,
        "o": out,
    }


def _longest() -> dict[str, Any]:
    args = {
        "token": "0123456789abcdef",
        "since": "2026-10-12T09:00:00.000000Z",
        "scopes": ["projects:" + "x" * 200, "y" * 200],
        "prompt_times": ["2026-10-12T09:00:00.000000Z"] * 50,
        "compacted": True,
    }
    out = _instruction(args)
    assert len(out) <= capture.INSTRUCTION_MAX_CHARS
    return {
        "k": "longest",
        "token": args["token"],
        "since": args["since"],
        "scopes": args["scopes"],
        "times": args["prompt_times"],
        "compacted": True,
        "n": len(out),
        "sha": hashlib.sha256(out.encode()).hexdigest(),
    }


def _times(n: int) -> list[str]:
    return ["" if i % 7 == 3 else "2026-10-12T09:%02d:00Z" % (i % 60) for i in range(n)]


def _instr_rows() -> list[dict[str, Any]]:
    tok = "0123456789abcdef"
    return [
        _instr_row(tok, None, []),
        _instr_row(tok, "", []),
        _instr_row(tok, "2026-10-12T09:00:00.000000Z", ["projects:x"]),
        _instr_row(tok, " ", ["", ""]),
        _instr_row(tok, None, [" ", "projects:x"]),
        _instr_row(tok, None, ['projects:"q"', "a,b", ""]),
        _instr_row(tok, None, [], _times(0)),
        _instr_row(tok, None, [], _times(20)),
        _instr_row(tok, None, [], _times(25)),
        _instr_row(tok, None, [], ["", "", ""]),
        _instr_row(tok, None, [], compacted=True),
        _instr_row(" a token with spaces ", "since", ["s"], ["t1", "", "t2"], True),
        _instr_row("", None, ["projects:caf\xe9"]),
    ]


def _scopes_rows() -> list[dict[str, Any]]:
    cases: list[list[str]] = [
        [],
        [""],
        ["", ""],
        [" "],
        ["projects:x"],
        ["projects:x", "", "projects:y"],
        ['say "hi"', "a, b"],
        ["\u3000"],
    ]
    return [{"k": "scopes", "s": s, "o": capture._scopes_line(s)} for s in cases]


def _mint_rows() -> list[dict[str, Any]]:
    rows = []
    for raw in (
        bytes(range(8)),
        b"\xff" * 8,
        b"\x00" * 8,
        bytes.fromhex("a0b1c2d3e4f50617"),
    ):
        with mock.patch("secrets.token_bytes", return_value=raw):
            out = capture.mint_token()
        rows.append({"k": "mint", "b": raw.hex(), "o": out})
    return rows


_SOURCES = [
    "",
    "x",
    "capture",
    "Capture:abc",
    " capture:abc",
    "capture:",
    "capture: ",
    "capture:abc",
    "capture: abc ",
    "capture:\t\n\x0b\x0c\r\x1c\x1d\x1e\x1fabc\x1f \x85",
    "capture:\xa0ab c\u3000",
    "capture:capture:abc",
    "capture:a\ud800",
]


def _token_rows() -> list[dict[str, Any]]:
    rows = []
    for s in _SOURCES:
        out = capture.token_of(s)
        o = None if out is None else text_field("o", out)
        rows.append({"k": "token_of", **text_field("s", s), **(o or {"o": None})})
    return rows


_TOKEN_TESTS = [
    "0123456789abcdef",
    "fedcba9876543210",
    "0123456789ABCDEF",
    "0123456789abcde",
    "0123456789abcdef0",
    "0123456789abcdef\n",
    " 0123456789abcdef",
    "0123456789abcdeg",
    "\uff10123456789abcdef",
    "\u0660123456789abcdef",
    "",
]


def _is_token_rows() -> list[dict[str, Any]]:
    return [
        {
            "k": "is_token",
            **text_field("t", t),
            "o": capture._TOKEN_RE.fullmatch(t) is not None,
        }
        for t in _TOKEN_TESTS
    ]


def _hash_row(t: str) -> dict[str, Any]:
    try:
        out = capture.body_hash(t)
    except UnicodeEncodeError:
        out = "UnicodeEncodeError"
    return {"k": "body_hash", **text_field("t", t), "o": out}


_BODIES = [
    "",
    " ",
    "a",
    "Hello World",
    "  Hello \t\n World  ",
    "hello world",
    "HELLO WORLD",
    "a\x1cb\x1dc\x1ed\x1fe",
    "a\x0bb\x0cc\rd",
    "a\x85b",
    "a\xa0b\u3000c",
    "STRASSE stra\xdfe",
    "Caf\xc9 caf\xe9",
    "a\u200bb",
    "x" * 300,
    "a\ud800b",
    "\udfff",
]

_UNICODE_BODIES = [
    "a\u1680b",
    "a\u2000b\u200ac",
    "a\u2028b\u2029c",
    "a\u202fb\u205fc",
    "a\u180eb",
    "\u1e9e",
    "\u0130stanbul",
    "\ufb03",
    "\u0390",
    "\u13f8\u13a0",
    "\U00010400",
    "\U0001e921",
    "\u03a3\u03c3\u03c2",
]


def _row(seq: int, ts: str, payload: str) -> LogRow:
    return LogRow(seq, ts, None, "capture", payload, "", "")


def _opt(name: str, value: str | None) -> dict[str, Any]:
    return {name: None} if value is None else text_field(name, value)


def _record(rec: Any) -> dict[str, Any] | None:
    if rec is None:
        return None
    out: dict[str, Any] = {}
    for name, value in vars(rec).items():
        if isinstance(value, bool):
            raise TypeError(name)
        if isinstance(value, int):
            out[name] = str(value)
        elif isinstance(value, datetime):
            out[name] = value.isoformat()
        elif name == "relations_pending":
            out[name] = [[k, list(v)] for k, v in value.items()]
        elif name == "review":
            out[name] = None if value is None else neutral(value)
        else:
            out.update(_opt(name, value))
    return out


_TS = "2026-11-15T10:00:00.000Z"

_BATCH_PAYLOADS = [
    '{"batch":"b1","token":"0123456789abcdef","session_id":"s1"}',
    '{"batch":"b1","token":"t","session_id":"s1","mode":"checkpoint_compacted",'
    '"offset":120,"transcript_bytes":4096,"transcript_path":"/t.jsonl",'
    '"worktree_root":"/w"}',
    '{"batch":"b1","token":"t","session_id":"s1","mode":"","offset":true,'
    '"transcript_bytes":false,"transcript_path":"","worktree_root":7}',
    '{"batch":"b1","token":"t","session_id":"s1","mode":3,"offset":1.0,'
    '"transcript_bytes":"12","transcript_path":null,"worktree_root":[]}',
    '{"batch":"b1","token":"t","session_id":"s1","offset":-5,"transcript_bytes":-0}',
    '{"batch":"b1","token":"t","session_id":"s1",'
    '"offset":123456789012345678901234567890,'
    '"transcript_bytes":-9223372036854775809}',
    '{"batch":"b1","token":"t","session_id":"s1","offset":18446744073709551616}',
    '{"batch":"b1","token":"t","session_id":"s1","offset":1e3}',
    '{"batch":"","token":"t","session_id":"s1"}',
    '{"batch":"b1","token":"","session_id":"s1"}',
    '{"batch":"b1","token":"t","session_id":""}',
    '{"batch":"b1","token":"t"}',
    '{"batch":1,"token":"t","session_id":"s1"}',
    '{"batch":"b1","token":null,"session_id":"s1"}',
    '{"batch":"a","batch":"b","token":"t","session_id":"s1"}',
    '{"batch":"b\\ud800","token":"t","session_id":"s\\u00e9"}',
    ' \n{"batch":"b1","token":"t","session_id":"s1"}\t ',
    '\ufeff{"batch":"b1","token":"t","session_id":"s1"}',
    '{"batch":"b1","token":"t","session_id":"s1",}',
    '{"batch":"b1","token":"t","session_id":"s1","offset":NaN}',
    "",
    "{",
    "not json",
    "[]",
    '["batch","b1"]',
    '"text"',
    "42",
    "null",
    "true",
    "NaN",
    "{}",
]

_BATCH_TS = [
    _TS,
    "2026-11-15T10:00:00+00:00",
    "2026-11-15T12:00:00+02:00",
    "2026-11-15T10:00:00-05:30",
    "2026-11-15T10:00:00",
    "2026-11-15T10:00:00.123456Z",
    "2026-11-15",
    "",
    "not a time",
    "2026-13-01T00:00:00Z",
]

_CLOSE_PAYLOADS = [
    '{"batch":"b1","session_id":"s1"}',
    '{"batch":"b1","session_id":"s1","outcome":"interrupted","watermark":4096,'
    '"transcript_bytes":8192,"relations_pending":{"m1":["a","b"]}}',
    '{"batch":"b1","session_id":"s1","outcome":"","watermark":true,'
    '"transcript_bytes":null}',
    '{"batch":"b1","session_id":"s1","outcome":"bogus",'
    '"watermark":99999999999999999999999999999999}',
    '{"batch":"b1","session_id":"s1","relations_pending":{"m1":["a",1,null,"b",'
    '["c"],{"d":1}],"m2":"x","m3":[],"m4":{"a":1},"m5":null,"m6":["z"]}}',
    '{"batch":"b1","session_id":"s1","relations_pending":[["m1",["a"]]]}',
    '{"batch":"b1","session_id":"s1","relations_pending":"m1"}',
    '{"batch":"b1","session_id":"s1","relations_pending":{"m1":["a"],"m1":["b"]}}',
    '{"batch":"b1","session_id":"s1","relations_pending":{"":["a"]}}',
    '{"batch":"b1"}',
    '{"session_id":"s1"}',
    '{"batch":"b1","session_id":0}',
    "[1]",
    "{bad",
]

_MEMBER_PAYLOADS = [
    '{"batch":"b1","memory_id":"m1","body_hash":"h"}',
    '{"batch":"b1","memory_id":"m1","body_hash":"h","harness_session":"hs",'
    '"server_session":"ss","joined_by":"bridge","review":{"unsafe":0.1,'
    '"secret":0,"standing":1,"nested":{"a":[1,"x",null,true]}}}',
    '{"batch":"b1","memory_id":"m1","body_hash":"h","harness_session":"",'
    '"server_session":1,"joined_by":"","review":{}}',
    '{"batch":"b1","memory_id":"m1","body_hash":"h","review":[1,2]}',
    '{"batch":"b1","memory_id":"m1","body_hash":"h","review":"yes"}',
    '{"batch":"b1","memory_id":"m1","body_hash":"h","review":null}',
    '{"batch":"b1","memory_id":"m1","body_hash":"h","review":3}',
    '{"batch":"b1","memory_id":"m1","body_hash":"h","joined_by":false}',
    '{"batch":"b1","memory_id":"m1","body_hash":""}',
    '{"batch":"b1","memory_id":"","body_hash":"h"}',
    '{"memory_id":"m1","body_hash":"h"}',
    '{"batch":"b1","memory_id":"m1","body_hash":["h"]}',
    '{"batch":"b1","memory_id":"m1","body_hash":"h","review":{"big":'
    "123456789012345678901234567890}}",
    "",
    "[]",
]


def _reader_rows() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []

    def add(kind: str, fn: Any, seq: int, ts: str, payload: str) -> None:
        rec = fn(_row(seq, ts, payload))
        rows.append(
            {"k": kind, "seq": seq, "ts": ts, "payload": payload, "o": _record(rec)}
        )

    for i, p in enumerate(_BATCH_PAYLOADS):
        add("batch", capture._batch_of, i + 1, _TS, p)
    for i, ts in enumerate(_BATCH_TS):
        add("batch", capture._batch_of, 100 + i, ts, _BATCH_PAYLOADS[0])
    add("batch", capture._batch_of, 0, _TS, _BATCH_PAYLOADS[0])
    add("batch", capture._batch_of, -3, _TS, _BATCH_PAYLOADS[0])
    add("batch", capture._batch_of, 2**62, _TS, _BATCH_PAYLOADS[0])
    # The int digit limit: 4,300 digits read, 4,301 refused (ValueError).
    for n in (4300, 4301):
        p = '{"batch":"b1","token":"t","session_id":"s1","offset":%s}' % ("9" * n)
        add("batch", capture._batch_of, 7, _TS, p)
    for i, p in enumerate(_CLOSE_PAYLOADS):
        add("close", capture._close_of, 200 + i, _TS, p)
    for ts in ("2026-11-15T10:00:00+01:00", "garbage"):
        add("close", capture._close_of, 250, ts, _CLOSE_PAYLOADS[0])
    for i, p in enumerate(_MEMBER_PAYLOADS):
        add("member", capture._member_of, 300 + i, _TS, p)
    return rows


_EXPIRED = [
    (_TS, "2026-11-15T10:30:00+00:00"),
    (_TS, "2026-11-15T10:29:59.999999+00:00"),
    (_TS, "2026-11-15T10:30:00.000001+00:00"),
    (_TS, "2026-11-15T09:00:00+00:00"),
    (_TS, "2026-11-15T10:00:00+00:00"),
    (_TS, "2026-11-15T11:30:00+01:00"),
    (_TS, "2026-11-15T11:29:59+01:00"),
    ("2026-11-15T12:00:00+02:00", "2026-11-15T10:30:00+00:00"),
    ("2026-11-15T12:00:00+02:00", "2026-11-15T10:29:59+00:00"),
    ("2026-11-15T10:00:00", "2026-11-15T10:30:00+00:00"),
    ("garbage", "0001-01-01T00:29:59+00:00"),
    ("garbage", "0001-01-01T00:30:00+00:00"),
    (_TS, "2026-11-15T10:30:00"),
    (_TS, "2026-11-15T10:00:00"),
]


def _expired_rows() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    for ts, now in _EXPIRED:
        batch = capture._batch_of(_row(1, ts, _BATCH_PAYLOADS[0]))
        assert batch is not None
        try:
            out: Any = batch.expired(datetime.fromisoformat(now))
        except TypeError:
            out = "TypeError"
        rows.append({"k": "expired", "ts": ts, "now": now, "o": out})
    return rows


def _blocks() -> dict[str, Any]:
    digest = hashlib.sha256()
    count = 0
    for start in range(0, 0x110000, 256):
        text = "".join(
            chr(c) + "a" for c in range(start, start + 256) if not 0xD800 <= c <= 0xDFFF
        )
        if not text:
            continue
        digest.update(f"{start:x}:{capture.body_hash(text)}\n".encode("ascii"))
        count += 1
    return {"k": "blocks", "count": count, "sha": digest.hexdigest()}


def generate() -> dict[str, bytes]:
    """``capture_batch.jsonl``: not gated."""
    rows = [
        *_scopes_rows(),
        *_instr_rows(),
        _longest(),
        _sweep(),
        *_mint_rows(),
        *_token_rows(),
        *_is_token_rows(),
        *(_hash_row(t) for t in _BODIES),
        *_expired_rows(),
        *_reader_rows(),
    ]
    rules = capture.CAPTURE_RULES
    header = {
        "k": "consts",
        "rules": rules,
        "rules_len": len(rules),
        "rules_sha": hashlib.sha256(rules.encode()).hexdigest(),
        "max_chars": capture.INSTRUCTION_MAX_CHARS,
        "max_times": capture.MAX_PROMPT_TIMES,
        "setup_note": capture._SETUP_NOTE,
        "source_prefix": capture.SOURCE_PREFIX,
        "token_bytes": capture.TOKEN_BYTES,
        "token_pattern": capture._TOKEN_RE.pattern,
        "ttl_seconds": capture.BATCH_TTL.total_seconds(),
        "modes": [capture.MODE_CHECKPOINT, capture.MODE_CHECKPOINT_COMPACTED],
        "outcomes": [
            capture.OUTCOME_SETTLED,
            capture.OUTCOME_INTERRUPTED,
            capture.OUTCOME_EXPIRED,
            capture.OUTCOME_FAILED,
        ],
        "outcome_set": sorted(capture._OUTCOMES),
        "joined_by": [capture.JOINED_BY_STOP_SESSION, capture.JOINED_BY_BRIDGE],
        "rule_names": [
            capture.TOKEN_UNKNOWN,
            capture.BATCH_CLOSED,
            capture.BATCH_EXPIRED,
        ],
        "errors": [
            [cls.__name__, cls.__bases__[0].__name__]
            for cls in (
                capture.CaptureError,
                capture.BatchAlreadyOpenError,
                capture.BatchClosedError,
            )
        ],
        "cases": len(rows),
    }
    return {"capture_batch.jsonl": jsonl([header, *rows])}


def generate_unicode() -> dict[str, bytes]:
    """``capture_batch_unicode.jsonl``: gated on the Unicode version."""
    rows = [
        *(_hash_row(t) for t in _UNICODE_BODIES),
        *(
            {
                "k": "token_of",
                **text_field("s", s),
                **text_field("o", capture.token_of(s) or ""),
            }
            for s in ("capture:\u2000ab\u1680", "capture:\u180eab\u180e")
        ),
        _blocks(),
    ]
    header = {"k": "unicode", "cases": len(rows)}
    return {"capture_batch_unicode.jsonl": jsonl([header, *rows])}
