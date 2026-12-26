"""One question and one answer between the door and the service.

The door (`door.py`) talks to the internet and holds nothing. The service
(`service.py`) holds the store and answers on a socket in the file system. Each
question is a connection of its own: a length, a JSON object, and the same back.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
from collections.abc import Mapping
from pathlib import Path
from typing import Any
from urllib.parse import urlsplit

__all__ = ["CALLBACKS", "Refused", "allowed_redirect", "ask", "receive", "send"]

#: Where Claude's apps get their answer (their documentation names both).
CALLBACKS = (
    "https://claude.ai/api/mcp/auth_callback",
    "https://claude.com/api/mcp/auth_callback",
)
#: The largest question, a tool call and its token, and the largest answer.
MAX_ASKED, MAX_ANSWERED = 512 * 1024, 4 * 1024 * 1024
ASK_SECONDS = 60.0


class Refused(Exception):
    """The service is not there, or did not answer as it should."""


def allowed_redirect(address: str, extra: tuple[str, ...] = ()) -> bool:
    """Whether a sign-in may answer to `address`: Claude's own, one the owner
    added, or an app on the computer the browser runs on."""
    if address in CALLBACKS or address in extra:
        return True
    try:
        parts = urlsplit(address)
        port = parts.port
    except ValueError:
        return False
    host = parts.hostname
    return (
        parts.scheme == "http"
        and host in ("localhost", "127.0.0.1", "::1")
        and port != 0
        and not (parts.username or parts.password or parts.fragment or parts.query)
        and address.isascii()
        and "\\" not in address
    )


async def receive(reader: asyncio.StreamReader, most: int) -> dict[str, Any]:
    size = int.from_bytes(await reader.readexactly(4), "big")
    if size > most:
        raise ValueError("too large")
    found = json.loads(await reader.readexactly(size))
    if not isinstance(found, dict):
        raise ValueError("not an object")
    return found


async def send(writer: asyncio.StreamWriter, what: Mapping[str, Any]) -> None:
    body = json.dumps(what, ensure_ascii=False).encode("utf-8", "replace")
    writer.write(len(body).to_bytes(4, "big") + body)
    await writer.drain()


async def ask(path: Path, what: Mapping[str, Any]) -> dict[str, Any]:
    """The service's answer to `what`."""
    try:
        async with asyncio.timeout(ASK_SECONDS):
            reader, writer = await asyncio.open_unix_connection(str(path))
            try:
                await send(writer, what)
                return await receive(reader, MAX_ANSWERED)
            finally:
                writer.close()
                with contextlib.suppress(OSError):
                    await writer.wait_closed()
    except (OSError, ValueError, EOFError, TimeoutError) as exc:
        raise Refused(type(exc).__name__) from None
