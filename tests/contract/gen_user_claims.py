"""Fixtures: the user-claim detector and `UserClaimGate`
(``user_claims.jsonl``, ``user_claims_unicode.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/user_claims.rs``. This pins it to
`handlers.write_gates`' `_SENTENCE_SPLIT_RE`, `_HARD_WRAP_RE`,
`_LIST_PREFIX_RE`, `_SMART_APOSTROPHES`, `_PREFERENCE_RE`,
`_USER_CLAIM_RE`, `_sentence_spans`, `_first_unquoted`,
`_find_user_claims` and `UserClaimGate.evaluate`. Rows, after a header
with the count of the lines after it:

- ``{"k": "pat", "id": name, "p": text, "f": flags}`` (not gated only):
  each pattern's text and `re.Pattern.flags`, by its inventory id;
- ``{"k": "spans", "t": text, "o": [[start, end], ...]}``:
  `_sentence_spans`;
- ``{"k": "find", "t": body, "o": [[phrase, sentence], ...]}``:
  `_find_user_claims`;
- ``{"k": "gate", "cat": category, "t": body, "scopes": [...], "ack":
  bool, "r": result, "hits": [[phrase, sentence], ...]}``: one
  ``evaluate`` over a fresh `GateContext` whose ``user_claim_hits`` is set
  to `PRE` first, so ``hits`` shows whether the gate replaced the list.
  ``r`` is ``"continue"`` or ``{"response": value, "event": [[key, value],
  ...]}``, the event's pairs in ``event_kwargs``' order;
- ``{"k": "rep", "head": text, "unit": text, "n": count, "tail": text,
  "o": hits}``: the hostile bodies, ``head + unit * n + tail``, with the
  reference's hits (their timing is the robustness test's);
- ``{"k": "sweep", ...}``: ``count`` bodies drawn from ``words`` and
  ``seps`` by the LCG of `_lcg` from ``seed``: per body, ``1 + (s >> 33)
  % most`` words, each followed by a separator, each pick ``(s >> 33) %
  len(list)`` after one LCG step. The answer of a body is each hit as
  ``phrase + "\\x1f" + sentence + "\\n"``, then NUL; ``sha`` is the
  SHA-256 of the answers in order, as UTF-8 (surrogates as
  ``surrogatepass``); ``hits`` counts the hits and ``bodies`` the bodies
  with at least one.

A value is a text, a bool, a list, or ``{"dict": [[key, value], ...]}``
in the dict's insertion order; a text holding a surrogate is ``{"cps":
[...]}``, and a row's ``t`` is ``t_cps`` then.

``user_claims.jsonl`` holds texts of ASCII, the BMP punctuation
U+2014, U+2018, U+2019, U+201C, U+201D and U+2022 (literals of the
patterns and the span reader or plain punctuation, outside ``\\w``,
``\\s``, ``\\d`` and every case fold in every Unicode version) and lone
surrogates; it is ungated. ``user_claims_unicode.jsonl`` holds the case
folding, ``\\b``, ``\\w``, ``\\s``, ``\\d`` and `str.strip` past ASCII and
is gated on the Unicode data. No answer follows the Python release or
the platform.
"""

from __future__ import annotations

import hashlib
from collections.abc import Iterator
from typing import Any

from bettermemory.handlers import write_gates as wg
from bettermemory.models import Category

from ._common import has_surrogate, jsonl, text_field

PATTERNS: list[tuple[str, Any]] = [
    ("_SENTENCE_SPLIT_RE", wg._SENTENCE_SPLIT_RE),
    ("_HARD_WRAP_RE", wg._HARD_WRAP_RE),
    ("_LIST_PREFIX_RE", wg._LIST_PREFIX_RE),
    ("_PREFERENCE_RE", wg._PREFERENCE_RE),
    ("_USER_CLAIM_RE", wg._USER_CLAIM_RE),
]

#: The hits set on the context before each gate row.
PRE = [("pre", "pre")]

_STABLE = frozenset({0x2014, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022})


def _stable(text: str) -> bool:
    return all(
        ord(ch) < 0x80 or ord(ch) in _STABLE or 0xD800 <= ord(ch) <= 0xDFFF
        for ch in text
    )


def _s(text: str) -> Any:
    return {"cps": [ord(ch) for ch in text]} if has_surrogate(text) else text


def _v(value: Any) -> Any:
    if isinstance(value, str):
        return _s(value)
    if isinstance(value, bool):
        return value
    if isinstance(value, (list, tuple)):
        return [_v(x) for x in value]
    if isinstance(value, dict):
        return {"dict": [[_s(k), _v(x)] for k, x in value.items()]}
    raise TypeError(type(value).__name__)


def _hits(hits: list[Any]) -> list[list[Any]]:
    return [[_s(h.phrase), _s(h.sentence)] for h in hits]


def _find(text: str) -> list[list[Any]]:
    return _hits(wg._find_user_claims(text))


# --- the curated texts -------------------------------------------------------

_SPAN_TEXTS: list[str] = [
    "",
    "One.",
    "One. Two",
    "One.  Two!\tThree?\nFour",
    "One.Two",
    "e.g. one",
    "x e.g. one",
    "i.e. one",
    "I.E. one",
    "free.g. one",
    "foo.e.g. one",
    "xi.e. one",
    "One\n\n\nTwo",
    "One.\n\nTwo",
    "One. \n Two",
    "\nOne\n",
    "...  ",
    "One.\x1cTwo\x1fThree",
    "One.— Two",
    "\ud800. \udfff",
]

_FIND_TEXTS: list[str] = [
    "",
    "   ",
    "\n\n",
    "A plain fact about the hook.",
    # _PREFERENCE_RE, each branch.
    "I prefer tabs.",
    "i like rust",
    "I love it",
    "I hate it",
    "I avoid it",
    "I always do it",
    "I never do it",
    "I usually do it",
    "I use vim",
    "I user vim",
    "I preferred tabs",
    "I want tabs",
    "I want you to stop",
    "I want  you to stop",
    "I want yourself",
    "I need you",
    "I need\tyou",
    "I need tabs",
    "I'm using zsh",
    "Im using zsh",
    "I am using zsh",
    "I’m using zsh",
    "I‘m using zsh",
    "I'mm using zsh",
    "I've been using zsh",
    "Ive been using zsh",
    "I have been using zsh",
    "I’ve been using zsh",
    "We use Rust",
    "we prefer Rust",
    "We avoid Rust",
    "we always ship",
    "We never ship",
    "We useful",
    "We're using Rust",
    "Were using Rust",
    "we are using Rust",
    "We’re using Rust",
    "We've been using Rust",
    "We have been using Rust",
    "My editor is vim",
    "Our build runs fast",
    "our builds run fast",
    "my a b c d is x",
    "my a b c d e is x",
    "My editor prefers tabs",
    "My laptop lives here",
    "Myeditor is vim",
    "The note says my editor is vim",
    "my is x",
    "MY EDITOR IS VIM",
    "AI prefer it",
    "Hi like it",
    "XI like it",
    # List and quote prefixes before the anchored branch.
    "- my editor is vim",
    "* my editor is vim",
    "+ my editor is vim",
    "• my editor is vim",
    "> my editor is vim",
    "1. my editor is vim",
    "12) My editor is vim",
    "123. my editor is vim",
    "1234. my editor is vim",
    "1.my editor is vim",
    "-my editor is vim",
    "* - > 1. my editor is vim",
    "  -   my editor is vim  ",
    "- \n- my editor is vim",
    "-",
    "- ",
    "x\n- my editor is vim",
    "x\n1. my editor is vim",
    "x\n1) my editor is vim",
    "x\n10. my editor is vim",
    "x\n> my editor is vim",
    "x\n•my editor is vim",
    # The hard wrap.
    "Notes on the build\nmy editor is vim",
    "Notes on the build.\nmy editor is vim",
    "Notes on the build:\nmy editor is vim",
    "Notes on the build!\nmy editor is vim",
    "Notes on the build\n my editor is vim",
    "Notes on the build\n\nmy editor is vim",
    "Notes\r\nmy editor is vim",
    "Notes\nmy\neditor\nis vim",
    "Notes\n1.5 is my editor",
    "Notes\n1.x my editor is",
    "Notes\n1234. x",
    # Sentences and the split's exceptions.
    "Fine. I prefer tabs. James prefers spaces.",
    "We saw it, e.g. I prefer tabs",
    "We saw it, i.e. I prefer tabs",
    "A free.g. my editor is vim",
    "Done! my editor is vim",
    "Done? my editor is vim",
    "Done.my editor is vim",
    "Done.\x1cmy editor is vim",
    "One sentence: my editor is vim",
    # Quotation exempts _PREFERENCE_RE only.
    '"I prefer tabs" said the owner.',
    '"I prefer tabs" and I prefer spaces',
    "“I prefer tabs” said the owner.",
    "“I prefer tabs“ said the owner.",
    "‘I prefer tabs’ said the owner.",
    '"I prefer\ntabs" said the owner.',
    '"I prefer\n\ntabs" said the owner.',
    'He said "the rule. I prefer tabs" in the end.',
    'He said "the rule. I prefer tabs in the end.',
    '- "I prefer tabs" x',
    '"I prefer tabs',
    'I prefer tabs"',
    '"x" I prefer tabs',
    '"The user prefers tabs" said nobody.',
    '"I prefer tabs" and the user prefers spaces',
    '"I prefer tabs" "I like it"',
    '"my editor is vim"',
    # The lead before a quotation counts every whitespace str.isspace
    # reads, not only space, tab, LF and CR.
    '\x0b\x0b"I prefer tabs" x',
    '\x0c\x0c"I prefer tabs" x',
    '\x1c\x1c"I prefer tabs" x',
    '\x1f\x1e"I prefer tabs" x',
    '\x0b\x0c\x1d"I prefer tabs" and I prefer spaces',
    # _USER_CLAIM_RE, each branch.
    "The user prefers tabs",
    "the user always uses vim",
    "THE USER IS here",
    "The User Hates it",
    "the user  never  works late",
    "the user has a dog",
    "the user had a dog",
    "the users prefer tabs",
    "the user typically\tlikes it",
    "theuser prefers tabs",
    "The user's editor is vim",
    "The user's favourite text editor of all is vim",
    "The user's a b c d e is vim",
    "the user's editor prefers tabs",
    "The user's  editor  runs fast",
    "The user's is",
    "James prefers tabs",
    "James always prefers tabs",
    "James PREFERS tabs",
    "james prefers tabs",
    "JAMES prefers tabs",
    "Allegedly hates dark mode",
    "Holly likes dark mode",
    "Ly likes dark mode",
    "CI prefers it",
    "GitHub prefers it",
    "Black prefers double quotes",
    "Postgres runs on 5433",
    "Docker needs the daemon",
    "James generally  dislikes it",
    "James seldom likes it",
    "x-James loves it",
    "James_x loves it",
    "James lovesx it",
    "The user prefers x and I like y",
    "James likes x and the user prefers y",
    "The user said that James hates it",
    # Several sentences, one hit each at most.
    "I prefer tabs and I like spaces. We use both.\nThe user is here",
    "Line one\nline two. My editor is vim.\n\n- the user prefers tabs",
    # Lone surrogates.
    "\ud800 I prefer tabs",
    "I prefer \udfff. James likes \ud800",
    '"\ud800 I prefer"',
]

_GATE_ROWS: list[tuple[str, str, list[str], bool]] = [
    ("fact", "A plain fact about the hook.", ["projects:demo"], False),
    ("fact", "James prefers tabs.", ["projects:demo"], False),
    ("ambient", "James prefers tabs.", ["projects:demo"], False),
    ("fact", "James prefers tabs.", ["projects:demo"], True),
    ("user-inference", "James prefers tabs.", ["projects:demo"], False),
    ("user-inference", "James prefers tabs.", ["projects:demo"], True),
    ("user-inference", "A plain fact.", ["projects:demo"], False),
    ("fact", "", ["projects:demo"], False),
    ("ambient", "A plain fact.", [], True),
    (
        "fact",
        "I prefer tabs. The user’s editor is vim.\n- we use Rust",
        ["projects:demo", "global", "projects:demo"],
        False,
    ),
    ("fact", '"I prefer tabs" said the owner.', ["global"], False),
    ("fact", '"The user prefers tabs" said nobody.', [], False),
    ("ambient", "I’m using zsh \ud800", ["projects:\udfff"], False),
]

#: (head, unit, count at 2,000 characters, tail); a body is ``head +
#: unit * (count * size // 2000) + tail`` at each of `_HOSTILE_SIZES`.
_HOSTILE: list[tuple[str, str, int, str]] = [
    ("", "I prefer ", 222, ""),
    ("", '"I prefer x" ', 153, ""),
    ("my ", "a ", 1000, "is"),
    ("the user's ", "a ", 1000, " is"),
    ("", "James ", 250, "prefers"),
    ("", "e.g. ", 400, "I prefer"),
    ("", "\n", 2000, ""),
    ("x", "\n", 2000, "x"),
    ("", ". ", 1000, ""),
    ("", "- ", 1000, "my x is y"),
    ("", "1. ", 666, "my x is y"),
    ("", '"', 2000, ""),
    ("", "x\n", 1000, ""),
]
_HOSTILE_SIZES = (250, 2000)

#: The sweep's words, split on single spaces.
_SWEEP_WORDS: list[str] = [
    *(
        "I i we We my My our the The user user's user’s James Holly CI "
        "prefer prefers like likes love hate avoid always never usually use "
        "uses want need you is are was runs lives has works using I'm I’m "
        "We're been have editor tabs vim x e.g. i.e. - * • > 1. 12) \" “ ” "
        "‘ ’ —"
    ).split(" "),
    "I prefer",
    "I want you",
    "we use",
    "the user",
    "the user's editor",
    "James always prefers",
    "my editor is",
    "I’ve been using",
]
_SWEEP_SEPS: list[str] = [" ", " ", " ", " ", ". ", "\n", "\n\n", ", ", "! ", ":\n"]
_SWEEP_SEED = 20261203
_SWEEP_COUNT = 5000
_SWEEP_MOST = 14

_UNICODE_SWEEP_WORDS: list[str] = [
    *(
        "I İ ı we wE my mY ſ Ｍy the uſer user’s Émile Zoë Ölaf prefer "
        "preferſ like li\u212ae is iſ using editor x ١. ٣) \xa0 \u3000 é"
    ).split(" "),
    "İ preſer",
    "my éditeur iſ",
    "the uſer liKes",
    "Jameſ\u00a0prefers",
    "wE\u2003use",
]
_UNICODE_SWEEP_SEPS: list[str] = [
    " ",
    "\xa0",
    "\u2003",
    ". ",
    ".\u3000",
    "\n",
    "\u2028",
    "\u0085",
]
_UNICODE_SWEEP_SEED = 20261204
_UNICODE_SWEEP_COUNT = 2000


def _lcg(state: int) -> int:
    return (state * 6364136223846793005 + 1442695040888963407) % (1 << 64)


def sweep_bodies(
    seed: int, count: int, words: list[str], seps: list[str]
) -> Iterator[str]:
    state = seed
    for _ in range(count):
        state = _lcg(state)
        n = 1 + (state >> 33) % _SWEEP_MOST
        parts: list[str] = []
        for _ in range(n):
            state = _lcg(state)
            parts.append(words[(state >> 33) % len(words)])
            state = _lcg(state)
            parts.append(seps[(state >> 33) % len(seps)])
        yield "".join(parts)


def _sweep(seed: int, count: int, words: list[str], seps: list[str]) -> dict[str, Any]:
    h = hashlib.sha256()
    hits = bodies = n = 0
    for body in sweep_bodies(seed, count, words, seps):
        n += 1
        found = wg._find_user_claims(body)
        hits += len(found)
        bodies += bool(found)
        for hit in found:
            h.update(
                f"{hit.phrase}\x1f{hit.sentence}\n".encode("utf-8", "surrogatepass")
            )
        h.update(b"\0")
    return {
        "k": "sweep",
        "seed": seed,
        "count": n,
        "most": _SWEEP_MOST,
        "words": words,
        "seps": seps,
        "hits": hits,
        "bodies": bodies,
        "sha": h.hexdigest(),
    }


def _gate_row(cat: str, body: str, scopes: list[str], ack: bool) -> dict[str, Any]:
    gc = wg.GateContext(
        payload={"content": body, "scopes": list(scopes), "category": Category(cat)},
        force=False,
        acknowledge_transient=False,
        acknowledge_scope_mismatch=False,
        acknowledge_credential=False,
        acknowledge_user_claim=ack,
    )
    gc.user_claim_hits = [wg.UserClaimHit(phrase=p, sentence=s) for p, s in PRE]
    got = wg.UserClaimGate().evaluate(None, gc)  # type: ignore[arg-type]
    if isinstance(got, wg.Continue):
        result: Any = "continue"
    else:
        assert isinstance(got, wg.Reject)
        result = {
            "response": _v(got.response),
            "event": [[k, _v(x)] for k, x in got.event_kwargs.items()],
        }
    return {
        "k": "gate",
        "cat": cat,
        **text_field("t", body),
        "scopes": [_s(x) for x in scopes],
        "ack": ack,
        "r": result,
        "hits": _hits(gc.user_claim_hits),
    }


def _rows(unicode: bool) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    if not unicode:
        for name, pattern in PATTERNS:
            rows.append(
                {"k": "pat", "id": name, "p": pattern.pattern, "f": pattern.flags}
            )
    spans = list(_unicode_span_texts()) if unicode else _SPAN_TEXTS
    for t in spans:
        assert _stable(t) != unicode, t
        rows.append({"k": "spans", **text_field("t", t), "o": wg._sentence_spans(t)})
    finds = list(_unicode_find_texts()) if unicode else _FIND_TEXTS
    for t in finds:
        assert _stable(t) != unicode, t
        rows.append({"k": "find", **text_field("t", t), "o": _find(t)})
    if unicode:
        rows.append(
            _gate_row("fact", "Ｊames prefers. İ prefer tabs", ["global"], False)
        )
        rows.append(
            _sweep(
                _UNICODE_SWEEP_SEED,
                _UNICODE_SWEEP_COUNT,
                _UNICODE_SWEEP_WORDS,
                _UNICODE_SWEEP_SEPS,
            )
        )
        return rows
    for cat, body, scopes, ack in _GATE_ROWS:
        assert _stable(body) and all(_stable(s) for s in scopes)
        rows.append(_gate_row(cat, body, scopes, ack))
    for head, unit, full, tail in _HOSTILE:
        for size in _HOSTILE_SIZES:
            n = full * size // 2000
            rows.append(
                {
                    "k": "rep",
                    "head": head,
                    "unit": unit,
                    "n": n,
                    "tail": tail,
                    "o": _find(head + unit * n + tail),
                }
            )
    assert all(_stable(w) for w in _SWEEP_WORDS + _SWEEP_SEPS)
    rows.append(_sweep(_SWEEP_SEED, _SWEEP_COUNT, _SWEEP_WORDS, _SWEEP_SEPS))
    return rows


def _unicode_span_texts() -> Iterator[str]:
    yield "One.\xa0Two"
    yield "One.\u3000Two"
    yield "One.\u2028Two"
    yield "One\u2028Two"
    yield "One.\u0085Two"
    yield "One。 Two"
    yield "é.g. one"
    yield "xé.g. one"


def _unicode_find_texts() -> Iterator[str]:
    # IGNORECASE as `re` folds one code point against one.
    yield "İ prefer tabs"
    yield "ı prefer tabs"
    yield "I preſer tabs"
    yield "I li\u212ae tabs"
    yield "I uſe vim"
    yield "Wé use Rust"
    yield "ſe use Rust"
    yield "the uſer prefers tabs"
    yield "THE USER'ſ editor is vim"
    yield "James preferſ tabs"
    yield "James PREFERſ tabs"
    yield "Jameſ prefers tabs"
    yield "\u212aate prefers tabs"
    yield "Ｊames prefers tabs"
    # \b, \w, \s and \d past ASCII.
    yield "Émile prefers tabs"
    yield "Zoë prefers tabs"
    yield "Ölaf prefers tabs"
    yield "James\xa0prefers tabs"
    yield "James\u2003always\u3000prefers tabs"
    yield "I\xa0prefer tabs"
    yield "éI prefer tabs"
    yield "I prefer tabsé"
    yield "I want\xa0you"
    yield "my\xa0editor is vim"
    yield "my éditeur is vim"
    yield "my a é c d is vim"
    yield "the user's\u2003éditeur is vim"
    yield "١. my editor is vim"
    yield "١٢٣) my editor is vim"
    yield "١٢٣٤) my editor is vim"
    yield "５. my editor is vim"
    yield "-\xa0my editor is vim"
    yield ">\u3000my editor is vim"
    # str.strip and the split past ASCII.
    yield "\u3000my editor is vim\u3000"
    yield "\xa0\xa0my editor is vim"
    yield "x.\xa0my editor is vim"
    yield "x.\u2028my editor is vim"
    yield "x\u2028my editor is vim"
    yield "x\u0085my editor is vim"
    yield "Notes\n\xa0my editor is vim"
    yield "Notes\né my editor is vim"
    yield "Notes\n١. x"
    yield "I prefer\u200btabs"
    yield "\u180eI prefer tabs"
    yield '\xa0\xa0"I prefer tabs" x'
    yield '\u3000\u3000"I prefer tabs" x'


def generate() -> dict[str, bytes]:
    rows = _rows(unicode=False)
    return {"user_claims.jsonl": jsonl([{"k": "header", "cases": len(rows)}, *rows])}


def generate_unicode() -> dict[str, bytes]:
    """``user_claims_unicode.jsonl``: gated on the Unicode version."""
    rows = _rows(unicode=True)
    return {
        "user_claims_unicode.jsonl": jsonl([{"k": "header", "cases": len(rows)}, *rows])
    }
