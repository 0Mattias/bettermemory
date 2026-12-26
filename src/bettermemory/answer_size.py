"""How much text of memories one answer carries.

A memory may hold a megabyte, and an answer that carries it whole does not
reach the model: a client cuts what is too long for it, mid-word and without
a way on, or drops it. So an answer carries at most `ANSWER_TEXT_BYTES` of
the memories it is about, says which part it holds, and names the call that
gives the next one. A search hit carries a short text whole, since its reader
would open the memory next, and a longer one as a snippet marked ``cut``.
"""

from __future__ import annotations

from typing import Any

#: The UTF-8 bytes of memory text in one answer: about 10,000 tokens of
#: English, where Claude Code warns, and under the 25,000 it cuts at for a
#: text of any script.
ANSWER_TEXT_BYTES = 40_000

#: The longest text, in characters, that a search hit carries whole.
WHOLE_HIT_CHARS = 600

#: How many characters of whole texts one search carries, in rank order. The
#: hits after that keep the snippet the ranker cut, so a wide search costs
#: what its snippets do.
WHOLE_TEXTS_CHARS = 6_000

#: How far back from the limit a part looks for a space to end at, so that it
#: does not end inside a word.
_BACK_TO_A_SPACE = 200

#: The room, in bytes, that is worth beginning a text in that does not fit.
_LEAST = 1_000


class Room:
    """What is left of one answer's limit, for the texts it carries in turn."""

    def __init__(self, size: int = ANSWER_TEXT_BYTES) -> None:
        self.left = size

    def take(
        self, memory_id: str, body: str, start: int = 0
    ) -> tuple[str, dict[str, Any] | None]:
        """The text of the memory from the character `start` on, as far as
        there is room, and, unless that is the whole of it, which part it is:
        ``{from, to, of}`` in characters, and ``read_on``, the call that gives
        the next one."""
        if start < 0 or (start and start >= len(body)):
            raise ValueError(
                f"`start` is {start}, and the text has {len(body)} characters"
            )
        end = _end(body, start, self.left)
        text = body[start:end]
        self.left -= len(text.encode("utf-8", "surrogatepass"))
        if start == 0 and end == len(body):
            return text, None
        part: dict[str, Any] = {"from": start, "to": end, "of": len(body)}
        if end < len(body):
            part["read_on"] = f'memory_show(id="{memory_id}", start={end})'
        return text, part


def _end(body: str, start: int, room: int) -> int:
    """Where the part of `body` from `start` that fits in `room` ends."""
    # No character takes less than a byte, so the slice holds enough.
    raw = body[start : start + max(room, 0) + 1].encode("utf-8", "surrogatepass")
    if len(raw) <= room:
        return len(body)
    if room < _LEAST:
        return start
    end = start + len(raw[: max(room, 0)].decode("utf-8", "ignore"))
    for back in range(end, max(start, end - _BACK_TO_A_SPACE), -1):
        if body[back - 1].isspace():
            return back
    return end


__all__ = [
    "ANSWER_TEXT_BYTES",
    "WHOLE_HIT_CHARS",
    "WHOLE_TEXTS_CHARS",
    "Room",
]
