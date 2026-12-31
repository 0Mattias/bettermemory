"""Fixture: what an edit leaves, from ``handlers/update.py`` (unit
h_update-2): ``handler_update_edit.jsonl`` and
``handler_update_edit_unicode.jsonl`` and
``handler_update_edit_python.jsonl``.

The native build reads them in
``native/crates/bettermemory-core/src/handler_update_edit.rs``. The
generator calls the reference's own functions: `_new_category`,
`_gate_body_edit` (and through it the five gates), `_parse_link`,
`_new_links`, `_guard_change` and `_asks_standing`, with a duck-typed
deps holding the real `ResponseBuilder`. `standing.guarded_anywhere` (each
asked id that is in the row's guarded set, in the asked order),
`standing.answers`, `standing.asking`, `standing.refusal_rows`, the
store's `has_memory`, the guard's `caller_anchoring`, `recall.WORDS` and
`admission.Admission` answer from the row's script, and every call to
them is logged in order.

Values are written by `V` (a `str` as itself, ``{"$cps": [...]}`` when it
holds a surrogate; a dict as ``{"$d": [[key, value], ...]}`` in its
order). A text the credential detector takes for a secret is written
``{"$p": [...]}``, pieces of eight code points, so no line holds a whole
key shape. A link entry is written by `J`: `V`, with a float as
``{"$f": repr}``. A link is ``[type, target_id, note]``. ``o`` is the
answer, or ``{"err": class, "m": text}`` (``m`` left out where the text
follows the Python release: the unhashable link type, which 3.14
rewords). A tuple, which only the gated file holds, is ``{"$t": [...]}``.

Rows by ``k``:

- ``category``: `_new_category` with the record's category ``ex`` and
  the call's ``c``; ``o`` is the value or None.
- ``gate``: `_gate_body_edit` on a record with body ``old`` and category
  ``ex``, with ``content`` (None for no body edit), the category left
  ``cat`` and ``ack`` (credential, transient, user claim, truncation);
  ``o`` is ``[body, refusal, credentials_acknowledged,
  user_claims_acknowledged, truncation_acknowledged,
  markers_acknowledged]``.
- ``link``: `_parse_link(i, e)`.
- ``links``: `_new_links(id, existing, l)`, the record's links ``ex``;
  ``n`` in place of ``l`` is ``n`` supersedes links to ``ID(1)`` up.
- ``guard``: `_guard_change` with the record ``ex`` (``body``,
  ``scopes``, ``cat``, ``links``), the change's ``body``, ``scopes``,
  ``cat``, ``links`` and ``p``, ``said``, and the script: ``g`` (the
  guarded set), ``a`` (the answers), ``has``, ``asking``, ``caller``
  (``{"co": checkout}`` or ``{"raise": text}``), ``seen``, ``holds``;
  ``refusal_rows`` answers ``[{"id": id}, ...]``. ``o`` is ``[refusal,
  held]`` with held ``[door, records, quote, checked]``.
- ``asks``: `_asks_standing` over ``old``, ``new``, ``p`` and the
  switch ``asking``.

``handler_update_edit.jsonl`` is not gated: its bodies are ASCII, and
every text in it is the reference's own or a `repr` of an ASCII `str`
or `float`. ``handler_update_edit_unicode.jsonl`` holds bodies past ASCII
(`str.strip` over Unicode whitespace, the user-claim detector's case and
apostrophes, the lengths in code points), gated on the Unicode data.
``handler_update_edit_python.jsonl`` holds the unhashable link type's
`TypeError` with its text, which follows the Python release, gated on it.
"""

from __future__ import annotations

import types
from collections.abc import Iterator, Sequence
from datetime import UTC, datetime
from typing import Any
from unittest import mock

from bettermemory import admission, recall, standing
from bettermemory._response import ResponseBuilder
from bettermemory.credentials import find_credential_markers
from bettermemory.handlers import _guard
from bettermemory.handlers import update as U
from bettermemory.models import Category, LinkType, Memory, MemoryLink
from bettermemory.store_schema import StandingAnswer

from ._common import dumps_line, has_surrogate

_T = datetime(2026, 1, 2, 3, 4, 5, tzinfo=UTC)
PIECE = 8


def V(value: Any) -> Any:
    """A value compactly, as the module text says."""
    if isinstance(value, str):
        return {"$cps": [ord(c) for c in value]} if has_surrogate(value) else value
    if isinstance(value, dict):
        return {"$d": [[V(k), V(v)] for k, v in value.items()]}
    if isinstance(value, (list, tuple)):
        return [V(v) for v in value]
    assert value is None or isinstance(value, (bool, int)), value
    return value


def C(text: str | None) -> Any:
    """A body: in pieces where the credential detector reads a secret."""
    if text is not None and find_credential_markers(text):
        return {"$p": [text[i : i + PIECE] for i in range(0, len(text), PIECE)]}
    return V(text)


def J(value: Any) -> Any:
    """A link entry: `V`, with a float as its repr and a tuple as
    ``{"$t": [...]}``."""
    if isinstance(value, float):
        return {"$f": repr(value)}
    if isinstance(value, dict):
        return {"$d": [[J(k), J(v)] for k, v in value.items()]}
    if isinstance(value, list):
        return [J(v) for v in value]
    if isinstance(value, tuple):
        return {"$t": [J(v) for v in value]}
    return V(value)


def ID(n: int) -> str:
    """A valid ULID numbered `n`."""
    return f"01M8A{n:021d}"


R = ID(0)


def _p(*pieces: str) -> str:
    return "".join(pieces)


# Key shapes are spelled in pieces, so that no line of this file holds one.
AWS = _p("AKIAZ7Q2XKLM", "4PRT9WVB")
SECRET = _p("Zq8vR2mK", "9pL4xWt")


def _mem(
    body: str = "the body",
    cat: str | None = None,
    scopes: list[str] | None = None,
    links: list[list[Any]] | None = None,
) -> Memory:
    return Memory(
        id=R,
        scopes=scopes or ["global"],
        body=body,
        confidence="high",
        source="explicit-statement",
        created=_T,
        updated=_T,
        category=None if cat is None else Category(cat),
        links=[
            MemoryLink(
                type=LinkType(x[0]), target_id=x[1], note=x[2] if len(x) > 2 else None
            )
            for x in links or []
        ],
    )


def _link(link: MemoryLink) -> list[Any]:
    return [link.type.value, V(link.target_id), V(link.note)]


def _err(exc: BaseException, *, message: bool = True) -> dict[str, Any]:
    cls = "ValueError" if isinstance(exc, ValueError) else type(exc).__name__
    out: dict[str, Any] = {"err": cls}
    if message:
        out["m"] = V(str(exc))
    return out


# -- the category ----------------------------------------------------------------


def _category_rows() -> Iterator[dict[str, Any]]:
    for ex, c in (
        (None, None),
        ("fact", None),
        ("user-inference", None),
        (None, "fact"),
        (None, "ambient"),
        ("user-inference", "fact"),
        ("fact", "user-inference"),
        (None, "Fact"),
        (None, ""),
        ("ambient", "nope"),
        (None, " fact"),
    ):
        try:
            got = U._new_category(_mem(cat=ex), c)
            out: Any = None if got is None else got.value
        except ValueError as exc:
            out = _err(exc)
        yield {"k": "category", "ex": ex, "c": c, "o": out}


# -- the body gates ----------------------------------------------------------------

_DEPS: Any = types.SimpleNamespace(responses=ResponseBuilder(stale_after_days=30))
NONE = [False, False, False, False]
ALL = [True, True, True, True]
LONG = "The parser reads the header, then the body, then the trailer."


def _gate(
    content: str | None,
    *,
    old: str = LONG,
    ex: str | None = None,
    cat: str | None = "fact",
    ack: list[bool] | None = None,
    scopes: Sequence[str] = ("tools",),
    had: Sequence[str] = ("tools",),
) -> dict[str, Any]:
    ack = ack or NONE
    existing = _mem(body=old, cat=ex).model_copy(update={"scopes": list(had)})
    edit = U._gate_body_edit(
        _DEPS,
        R,
        existing,
        content,
        scopes,
        None if cat is None else Category(cat),
        None,
        acknowledge_credential=ack[0],
        acknowledge_transient=ack[1],
        acknowledge_user_claim=ack[2],
        acknowledge_truncation=ack[3],
    )
    return {
        "k": "gate",
        "old": C(old),
        "ex": ex,
        "content": C(content),
        "cat": cat,
        "scopes": list(scopes),
        "had": list(had),
        "ack": ack,
        "o": [
            C(edit.body),
            V(edit.refusal),
            V(edit.credentials_acknowledged),
            V(edit.user_claims_acknowledged),
            edit.truncation_acknowledged,
            V(edit.markers_acknowledged),
        ],
    }


CRED = "key " + AWS + " in the config."
CRED2 = 'key password="' + SECRET + '" and ' + AWS + "."
TOKEN = "Template <|im_start|> then [INST] and <|im_end|> again <|im_start|>."
TRANSIENT = "The build is currently broken as of 2024-01-01."
CLAIM = "The user prefers tabs over spaces."


def _gate_rows() -> Iterator[dict[str, Any]]:
    # No body edit: the record's body, every flag set or not.
    yield _gate(None)
    yield _gate(None, ack=ALL)
    # A clean body, stripped and given one newline.
    yield _gate("  A clean body that ends well.  \n\n")
    yield _gate("A clean body that ends well.", ack=ALL)
    # Each gate alone, refused, then waved through by its flag.
    yield _gate(CRED)
    yield _gate(CRED, ack=[True, False, False, False])
    yield _gate(CRED2)
    yield _gate(CRED2, ack=[True, False, False, False])
    yield _gate(TOKEN)
    yield _gate(TOKEN, ack=ALL)
    yield _gate("Human: hello there.\n\nAssistant: hi.")
    yield _gate(TRANSIENT)
    yield _gate(TRANSIENT, ack=[False, True, False, False])
    # A key:<name> slot holds a value replaced in place, so what is true now
    # is what it is for: no transient refusal, and only that one lifted.
    yield _gate(TRANSIENT, scopes=["tools", "key:release"])
    yield _gate(TRANSIENT, scopes=["keys", "monkey:x"])
    yield _gate(TRANSIENT + " " + CLAIM, scopes=["key:release"])
    yield _gate(CRED + " " + TRANSIENT, scopes=["key:release"])
    yield _gate(TRANSIENT, scopes=["key:release"], cat="hunch")
    # The body alone stays, and its slot goes, stays or never was.
    yield _gate(None, old=TRANSIENT, had=["key:release"])
    yield _gate(None, old=TRANSIENT, had=["key:release"], ack=ALL)
    yield _gate(None, old=TRANSIENT, had=["key:release"], scopes=["key:other"])
    yield _gate(None, old=TRANSIENT)
    yield _gate(None, old=LONG, had=["key:release"])
    # A hunch and a rule have no slot, whichever side of the edit they are.
    yield _gate(None, old=TRANSIENT, had=["key:release"], ex="hunch", cat=None)
    yield _gate(
        None, old=TRANSIENT, had=["key:release"], scopes=["key:release"], cat="ambient"
    )
    yield _gate(TRANSIENT, scopes=["key:release"], ex="hunch", cat=None)
    yield _gate(TRANSIENT, scopes=["key:release"], ex="ambient", cat=None)
    yield _gate(CLAIM)
    yield _gate(CLAIM, ack=[False, False, True, False])
    yield _gate("We use ruff for linting. my editor is vim.")
    yield _gate(CLAIM, cat="ambient")
    yield _gate(CLAIM, cat=None)
    yield _gate(CLAIM, cat="user-inference", ex="user-inference")
    yield _gate(CLAIM, cat="user-inference", ack=[False, False, True, False])
    # Two gates at once: the earlier one answers, the later is not read.
    yield _gate(CRED + " " + TOKEN)
    yield _gate(CRED + " " + TOKEN, ack=[True, False, False, False])
    yield _gate(TOKEN + " " + TRANSIENT, ack=ALL)
    yield _gate(TRANSIENT + " " + CLAIM)
    yield _gate(TRANSIENT + " " + CLAIM, ack=[False, True, False, False])
    yield _gate(TRANSIENT + " " + CLAIM, ack=[False, True, True, False])
    yield _gate(CLAIM + " and then", old=CLAIM + " and then some more words follow.")
    yield _gate(
        CLAIM + " and then",
        old=CLAIM + " and then some more words follow.",
        ack=[False, False, True, False],
    )
    yield _gate(CRED + " " + TRANSIENT, ack=[True, True, False, False])
    # The truncation gate: shorter and cut off; equal length; one code
    # point shorter; shorter but terminal; longer and cut off.
    yield _gate("The parser reads the header and then")
    yield _gate("The parser reads the header and then", ack=[False, False, False, True])
    yield _gate("The parser reads the header and then", ack=[True, True, True, False])
    yield _gate("x" * 61, old="y" * 61 + ".")
    yield _gate("x" * 60, old="y" * 60 + ".")
    yield _gate("x" * 61, old="y" * 61 + ".", ack=[False, False, False, True])
    yield _gate("x" * 61, old="y" * 61)
    yield _gate("x" * 61, old="y" * 61, ack=ALL)
    yield _gate("abc", old="abcd")
    yield _gate("abc", old="  abcd \n")
    yield _gate("abcd", old="abcd")
    yield _gate("Short.", old=LONG)
    yield _gate("Short.", old=LONG, ack=ALL)
    yield _gate(LONG + " and more of", old=LONG)
    yield _gate("  the value of  \n", old="the value of x.")
    yield _gate("the value of", old="")


# -- the links -------------------------------------------------------------------

S = "supersedes"


def _link_rows() -> Iterator[dict[str, Any]]:
    good = {"type": S, "target_id": ID(1)}
    entries: list[tuple[int, Any]] = [
        (0, good),
        (3, {"type": "extends", "target_id": ID(2), "note": "why"}),
        (0, {"type": "contradicts", "target_id": ID(2), "note": None}),
        (0, {"type": "depends_on", "target_id": ID(2), "note": ""}),
        (0, {"target_id": ID(1), "type": S}),
        # Not a dict: every JSON type.
        (0, [good]),
        (1, "supersedes"),
        (2, 7),
        (0, 1.5),
        (0, True),
        (0, None),
        # Unknown keys: sorted, the first named by repr, before anything else.
        (0, {"zeta": 1, "alpha": 2, "type": "bad"}),
        (0, {"type": S, "target_id": ID(1), "Note": "x"}),
        (0, {"it's": 1}),
        (0, {'a"b': 1, "a'b": 2}),
        (0, {"\udc80": 1}),
        # Missing keys: type first.
        (0, {}),
        (0, {"target_id": ID(1)}),
        (0, {"type": S}),
        (0, {"note": "x"}),
        # A type outside the link types, by repr.
        (0, {"type": "Supersedes", "target_id": ID(1)}),
        (0, {"type": None, "target_id": ID(1)}),
        (0, {"type": 3, "target_id": ID(1)}),
        (0, {"type": 2.5, "target_id": ID(1)}),
        (0, {"type": False, "target_id": ID(1)}),
        (0, {"type": "it's", "target_id": "bad"}),
        (0, {"type": "a\udc80", "target_id": ID(1)}),
        # A non-text note, after the type.
        (0, {"type": S, "target_id": ID(1), "note": 5}),
        (0, {"type": S, "target_id": ID(1), "note": ["x"]}),
        (0, {"type": "bad", "target_id": ID(1), "note": 5}),
        # The target id: not a ULID, not text.
        (0, {"type": S, "target_id": "nope"}),
        (0, {"type": S, "target_id": ""}),
        (0, {"type": S, "target_id": ID(1).lower()}),
        (0, {"type": S, "target_id": ID(1) + "0"}),
        (0, {"type": S, "target_id": "8" + ID(1)[1:]}),
        (0, {"type": S, "target_id": "01M8AI00000000000000000000"}),
        (0, {"type": S, "target_id": 5}),
        (0, {"type": S, "target_id": None}),
        (0, {"type": S, "target_id": [ID(1)]}),
        (0, {"type": S, "target_id": {"x": 1}}),
        (0, {"type": S, "target_id": 1.0}),
        (0, {"type": S, "target_id": "a'b\"c"}),
    ]
    for i, entry in entries:
        try:
            out: Any = _link(U._parse_link(i, entry))
        except ValueError as exc:
            out = _err(exc)
        yield {"k": "link", "i": i, "e": J(entry), "o": out}
    # An unhashable type: the class only, since 3.14 rewords the message.
    for entry in ({"type": [S], "target_id": ID(1)}, {"type": {}, "target_id": ID(1)}):
        try:
            U._parse_link(0, entry)
            raise AssertionError("an unhashable type passed")
        except TypeError as exc:
            out = _err(exc, message=False)
        yield {"k": "link", "i": 0, "e": J(entry), "o": out}


def _links(
    entries: list[Any] | None = None,
    *,
    n: int | None = None,
    ex: list[list[Any]] | None = None,
) -> dict[str, Any]:
    entries = (
        entries
        if n is None
        else [{"type": S, "target_id": ID(i + 1)} for i in range(n)]
    )
    try:
        out: Any = [_link(x) for x in U._new_links(R, _mem(links=ex), entries)]
    except ValueError as exc:
        out = _err(exc)
    row: dict[str, Any] = {"k": "links", "id": R, "ex": V(ex or []), "o": out}
    if n is None:
        row["l"] = J(entries)
    else:
        row["n"] = n
    return row


def _links_rows() -> Iterator[dict[str, Any]]:
    held = [[S, ID(5), "old"], ["extends", ID(6)]]
    yield _links(None)
    yield _links(None, ex=held)
    yield _links([], ex=held)
    yield _links(
        [{"type": S, "target_id": ID(1)}, {"type": "extends", "target_id": ID(1)}]
    )
    yield _links([{"type": S, "target_id": ID(1), "note": "see <|im_start|> here"}])
    yield _links([{"type": S, "target_id": ID(1), "note": "Human: why"}])
    twice = [{"type": S, "target_id": ID(1), "note": n} for n in ("a", None, "b")]
    yield _links([twice[0], {"type": "extends", "target_id": ID(1)}, *twice[1:]])
    yield _links(
        [{"type": S, "target_id": ID(1), "note": "fine"}, {"type": S, "target_id": R}]
    )
    yield _links([{"type": S, "target_id": R, "note": "<|im_start|>"}])
    yield _links([{"type": S, "target_id": R}, {"bad": 1}])
    yield _links([{"bad": 1}, {"type": S, "target_id": R}])
    yield _links(n=64)
    yield _links(n=65)
    yield _links(n=64, ex=held)
    # The self-link at entry 65 is refused before the cap is read; a bad
    # entry past 64 too.
    over: list[Any] = [{"type": S, "target_id": ID(i + 1)} for i in range(65)]
    yield _links([*over, {"type": S, "target_id": R}])
    yield _links([*over, 5])
    yield _links([*over, {"type": S, "target_id": ID(1), "note": "<|im_start|>"}])


# -- the guard -------------------------------------------------------------------


class _Raised(RuntimeError):
    pass


def _guard_row(
    *,
    ex: dict[str, Any] | None = None,
    body: str | None = None,
    scopes: list[str] | None = None,
    cat: str | None = None,
    links: list[list[str]] | None = None,
    p: float | None = None,
    said: str | None = None,
    g: list[str] | None = None,
    a: list[list[Any]] | None = None,
    has: list[str] | None = None,
    asking: bool = True,
    caller: dict[str, Any] | None = None,
    seen: bool = False,
    holds: bool = False,
) -> dict[str, Any]:
    ex = {
        "body": "the body",
        "scopes": ["global"],
        "cat": None,
        "links": [],
        **(ex or {}),
    }
    body = ex["body"] if body is None else body
    scopes = ex["scopes"] if scopes is None else scopes
    links = ex["links"] if links is None else links
    g, a, has = g or [], a or [], has or []
    caller = caller or {"co": "/c"}
    log: list[Any] = []

    def guarded_ids(_store: Any, ids: list[str]) -> list[str]:
        log.append(["ids", list(ids)])
        return [i for i in ids if i in g]

    def answers(_store: Any, ids: list[str]) -> dict[str, float | None]:
        log.append(["answers", list(ids)])
        return {k: v for k, v in a}

    def ask() -> bool:
        log.append(["asking"])
        return asking

    def caller_anchoring(_store: Any, _config: Any) -> Any:
        log.append(["caller"])
        if "raise" in caller:
            raise _Raised(caller["raise"])
        res = types.SimpleNamespace(checkout=caller["co"])
        return None, types.SimpleNamespace(
            resolution=res,
            model=types.SimpleNamespace(same_repository=lambda checkout: [checkout]),
        )

    def refusal_rows(_store: Any, ids: list[str], _adm: Any) -> Any:
        log.append(["rows", list(ids)])
        return [{"id": i} for i in ids]

    class Words:
        def seen(self, _path: Any, checkout: str) -> bool:
            log.append(["seen", checkout])
            return seen

        def holds(self, _path: Any, checkout: str, quote: str) -> bool:
            log.append(["holds", checkout, quote])
            return holds

    class Store:
        path = "S"

        def has_memory(self, memory_id: str) -> bool:
            log.append(["has", memory_id])
            return memory_id in (has or [])

    class Admission:
        @staticmethod
        def of(_strata: Any, who: Any) -> Any:
            return who

    deps: Any = types.SimpleNamespace(store=Store(), config=None)
    patches: list[Any] = [
        mock.patch.object(standing, "guarded_anywhere", guarded_ids),
        mock.patch.object(standing, "answers", answers),
        mock.patch.object(standing, "asking", ask),
        mock.patch.object(standing, "refusal_rows", refusal_rows),
        mock.patch.object(_guard, "caller_anchoring", caller_anchoring),
        mock.patch.object(recall, "WORDS", Words()),
        mock.patch.object(admission, "Admission", Admission),
    ]
    for patch in patches:
        patch.start()
    try:
        refusal, held = U._guard_change(
            deps,
            R,
            _mem(
                body=ex["body"], cat=ex["cat"], scopes=ex["scopes"], links=ex["links"]
            ),
            new_body=body,
            new_scopes=scopes,
            new_category=None if cat is None else Category(cat),
            new_links=[MemoryLink(type=LinkType(t), target_id=i) for t, i in links],
            new_until=None,
            standing_answer=None if p is None else StandingAnswer(p, "update", "x/y"),
            said=said,
        )
        out: Any = [
            V(refusal),
            None
            if held is None
            else [
                held.door,
                V(list(held.records)),
                V(held.words.quote),
                held.words.checked,
            ],
        ]
    except (ValueError, _Raised) as exc:
        out = _err(exc)
        if isinstance(exc, _Raised):
            out["err"] = "caller"
    finally:
        for patch in reversed(patches):
            patch.stop()
    return {
        "k": "guard",
        "ex": V(ex),
        "body": V(body),
        "scopes": V(scopes),
        "cat": cat,
        "links": V(links),
        "p": None if p is None else repr(p),
        "said": V(said),
        "g": V(g),
        "a": [[V(k), None if v is None else repr(v)] for k, v in a],
        "has": V(has),
        "asking": asking,
        "caller": V(caller),
        "seen": seen,
        "holds": holds,
        "log": log,
        "o": out,
    }


def _guard_rows() -> Iterator[dict[str, Any]]:
    # Not guarded: nothing asked of the switch.
    yield _guard_row(a=[[R, 0.9]])
    yield _guard_row(body="edited", p=0.9)
    # Guarded and the switch off.
    yield _guard_row(body="edited", p=0.9, g=[R], asking=False)
    # Guarded, refused without words; with words taken as given; with
    # words the hook saw and holds; with words it saw and does not hold;
    # with empty words.
    yield _guard_row(body="edited", p=0.9, g=[R])
    yield _guard_row(body="edited", p=0.9, g=[R], said="  keep it   short ")
    yield _guard_row(
        body="edited", p=0.9, g=[R], said="keep it short", seen=True, holds=True
    )
    yield _guard_row(body="edited", p=0.9, g=[R], said="keep it short", seen=True)
    yield _guard_row(body="edited", p=0.9, g=[R], said=" \t ")
    yield _guard_row(body="edited", p=0.9, g=[R], caller={"co": None}, said="as said")
    # The caller's error passes through.
    yield _guard_row(body="edited", p=0.9, g=[R], caller={"raise": "no caller"})
    # Rule S: the record stands, an added supersedes target held and not
    # guarded; refused with standing_write, then held on words.
    added = [[S, ID(3)], [S, ID(2)], ["extends", ID(4)]]
    yield _guard_row(links=added, p=0.9, has=[ID(2), ID(3)])
    yield _guard_row(links=added, p=0.9, has=[ID(2)], said="replace them")
    # Both: the record guarded and edited, one target guarded, one by rule S.
    yield _guard_row(
        body="edited", links=added, p=0.9, g=[R, ID(3)], has=[ID(2), ID(3)]
    )
    yield _guard_row(
        body="edited", links=added, p=0.9, g=[R, ID(3)], has=[ID(2)], said="as said"
    )
    # Only a guarded target, the record not standing: no rule S.
    yield _guard_row(links=added, p=0.1, g=[ID(2)], has=[ID(2), ID(3)])
    # The record's own answer read when the call gives none.
    yield _guard_row(cat="ambient", g=[R], a=[[R, None]])
    yield _guard_row(scopes=["other"], g=[R], a=[[R, 0.9]])


def _asks_rows() -> Iterator[dict[str, Any]]:
    for new, p, asking in (
        ("edited\n", None, True),
        ("edited\n", None, False),
        ("the body", None, True),
        ("edited\n", 0.5, True),
        ("edited\n", 0.0, False),
        ("the body", 0.5, True),
    ):
        log: list[Any] = []

        def ask(asking: bool = asking) -> bool:
            log.append(["asking"])
            return asking

        with mock.patch.object(standing, "asking", ask):
            out = U._asks_standing(
                _mem(body="the body"),
                new,
                None if p is None else StandingAnswer(p, "update", "x/y"),
            )
        yield {
            "k": "asks",
            "old": "the body",
            "new": new,
            "p": None if p is None else repr(p),
            "asking": asking,
            "log": log,
            "o": out,
        }


def _file(name: str, rows: list[dict[str, Any]]) -> dict[str, bytes]:
    header = {"fixture": name, "cases": len(rows)}
    lines = [dumps_line(header)] + [dumps_line(r) for r in rows]
    return {f"{name}.jsonl": ("\n".join(lines) + "\n").encode("ascii")}


def generate() -> dict[str, bytes]:
    rows = [
        {"k": "row", "o": U._ROW},
        {"k": "format", "o": U._LINK_FORMAT},
        *_category_rows(),
        *_gate_rows(),
        *_link_rows(),
        *_links_rows(),
        *_guard_rows(),
        *_asks_rows(),
    ]
    return _file("handler_update_edit", rows)


def _unhashable_rows() -> Iterator[dict[str, Any]]:
    """`_parse_link` over a link type the set test cannot hash, with the
    `TypeError`'s text: a list, a dict, a tuple holding each in both
    orders (tuplehash raises on the first unhashable item), and nested.
    3.11 to 3.13 word it ``unhashable type: 'list'``, 3.14 ``cannot use
    'list' as a set element (unhashable type: 'list')``; each release
    records its own text and the native build gives 3.13.13's."""
    types_: tuple[Any, ...] = (
        [S],
        {},
        {"a": 1},
        ([S], {}),
        ({}, [S]),
        (S, [S]),
        (S, ({},)),
        ((S, ([S], {})),),
        [[S]],
    )
    for type_ in types_:
        entry = {"type": type_, "target_id": ID(1)}
        try:
            U._parse_link(0, entry)
            raise AssertionError("an unhashable type passed")
        except TypeError as exc:
            out = _err(exc)
        yield {"k": "link", "i": 0, "e": J(entry), "o": out}


def generate_python() -> dict[str, bytes]:
    """The unhashable link type's `TypeError` text
    (``handler_update_edit_python.jsonl``, gated on the Python release)."""
    return _file("handler_update_edit_python", list(_unhashable_rows()))


def generate_unicode() -> dict[str, bytes]:
    rows = [
        # `str.strip` over Unicode whitespace, both bodies.
        _gate("　 A clean body that ends well.\u0085 "),
        _gate("　the value of ", old="　the value of x.　"),
        # Lengths and the tail in code points.
        _gate("é" * 61, old="é" * 61 + "."),
        _gate("é" * 60, old="é" * 61),
        _gate("café \U0001f600" * 12, old="café \U0001f600" * 12 + "."),
        _gate("\U0001f600" * 70, old="\U0001f600" * 71),
        # The user-claim detector's apostrophes and case past ASCII.
        _gate("I’m using zsh daily."),
        _gate("I’m using zsh daily.", ack=[False, False, True, False]),
        _gate("THE USER PREFERS café au lait."),
        _gate("The user prefers café.", cat="ambient"),
        _gate("Été: the user prefers tabs."),
        # The detectors past ASCII through the gates.
        _gate("café key " + AWS + " ünï"),
        _gate("café <|im_start|> — [INST]"),
        _gate("café is currently closed — right now"),
        _gate(
            "café is currently closed — right now",
            ack=[False, True, False, False],
        ),
    ]
    return _file("handler_update_edit_unicode", rows)
