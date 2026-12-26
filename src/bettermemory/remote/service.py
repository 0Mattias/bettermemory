"""The service: the only process of the remote server that holds the store.

It answers the door (`door.py`) on a socket in the file system and trusts it
with nothing. Every question carries the token of the connection it is for, and
what that connection may see, change and use up is decided here (`access.py`,
`reach.py`), so a door that somebody took over can do what the connections
passing through it can, and no more. Nothing it can ask for exports the store,
erases a text now, makes a connection or lists the ones there are.
"""

from __future__ import annotations

import asyncio
import contextlib
import datetime
import functools
import logging
import os
import socket
import stat
import time
from collections.abc import Awaitable, Callable, Mapping
from pathlib import Path
from typing import TYPE_CHECKING, Any
from urllib.parse import urlsplit

from mcp.server.mcpserver.exceptions import ToolError, UnexpectedToolError

from .._fsutil import ensure_owner_only_dir
from ..daemon import TOOL_WORKERS, _Workers
from ..outside_input import serve_connections
from ..store import TOOL_BUSY_TIMEOUT_SECONDS
from ..store_schema import NotFoundError
from .access import ACCESS_SECONDS, WRITES, Access, Held
from .places import Places
from .reach import CURRENT, Reach
from .tools import build
from .wire import MAX_ASKED, allowed_redirect, receive, send

if TYPE_CHECKING:
    from ..config import Config
    from ..store import Store

__all__ = ["Service"]

log = logging.getLogger("bettermemory.remote")

#: Calls of one connection that run at once; more wait.
AT_ONCE = 4
SWEEP_SECONDS = 600.0
#: How long the door has to send its question.
_ASKED_SECONDS = 10.0


class Service:
    def __init__(
        self,
        *,
        config: Config,
        store: Store,
        base: Path,
        redirects: tuple[str, ...] = (),
        clock: Callable[[], float] = time.time,
    ) -> None:
        serve_connections()
        self.access = Access(base / "access.sqlite", clock)
        self.places = Places(base, config)
        self.places.check(store)
        self.store = store
        self.redirects = redirects
        self._workers = _Workers(
            store,
            count=TOOL_WORKERS,
            name="remote",
            busy_timeout=TOOL_BUSY_TIMEOUT_SECONDS,
        )
        self._mcp, self.tools = build(
            config=config,
            store=store,
            places=self.places,
            offload=self._workers.run_coroutine,
            leave=self._leave,
        )
        self._running: dict[str, asyncio.Semaphore] = {}
        self._ops: dict[
            str, Callable[[Mapping[str, Any]], Awaitable[dict[str, Any]]]
        ] = {
            "who": self._who,
            "intro": self._intro,
            "tools": self._tools,
            "call": self._call,
            "connect": self._connect,
            "spend": self._spend,
            "renew": self._renew,
            "revoke": self._revoke,
        }

    # -- the questions --------------------------------------------------------

    async def answer(self, asked: Mapping[str, Any]) -> dict[str, Any]:
        op = self._ops.get(str(asked.get("op")))
        if op is None:
            return {"error": "unknown"}
        try:
            return await op(asked)
        except Exception:
            # What failed goes to the owner's log and not to the network.
            log.exception("a question of the door failed (%s)", asked.get("op"))
            return {"error": "failed"}

    def _held(self, asked: Mapping[str, Any]) -> Held | None:
        token = asked.get("token")
        return self.access.held("access", token) if isinstance(token, str) else None

    async def _who(self, asked: Mapping[str, Any]) -> dict[str, Any]:
        held = self._held(asked)
        return {"name": held.name} if held else {"error": "token"}

    async def _intro(self, asked: Mapping[str, Any]) -> dict[str, Any]:
        held = self._held(asked)
        if held is None:
            return {"error": "token"}
        with self._as(held):
            return {"text": await self.tools.introduction()}

    async def _tools(self, asked: Mapping[str, Any]) -> dict[str, Any]:
        if self._held(asked) is None:
            return {"error": "token"}
        return {"tools": [_dumped(tool) for tool in await self._mcp.list_tools()]}

    async def _call(self, asked: Mapping[str, Any]) -> dict[str, Any]:
        held = self._held(asked)
        if held is None:
            return {"error": "token"}
        name, args = asked.get("tool"), asked.get("args")
        if not isinstance(name, str) or not isinstance(args, dict):
            return {"error": "unknown"}
        running = self._running.setdefault(held.name, asyncio.Semaphore(AT_ONCE))
        async with running:
            with self._as(held):
                try:
                    result = _dumped(await self._mcp.call_tool(name, args))
                except UnexpectedToolError:
                    log.exception("%s failed for %s", name, held.name)
                    return _failed("this failed inside the memory; nothing was saved")
                except ToolError as exc:
                    return _failed(str(exc))
        if name == "memory_start":
            result["content"] += [
                {"type": "text", "text": f"Tell the user: {news}."}
                for news in self.access.news(held.name)
            ]
        return {"result": result}

    async def _connect(self, asked: Mapping[str, Any]) -> dict[str, Any]:
        code, client, redirect, challenge = (
            asked.get(k) for k in ("code", "client", "redirect", "challenge")
        )
        if not (
            isinstance(code, str)
            and isinstance(client, str)
            and isinstance(challenge, str)
            and isinstance(redirect, str)
            and allowed_redirect(redirect, self.redirects)
        ):
            return {"error": "unknown"}
        answer = self.access.connect(
            code[:100],
            client=client,
            app=urlsplit(redirect).hostname or "?",
            request={"redirect": redirect, "challenge": challenge},
        )
        return {"answer": answer} if answer else {"error": "code"}

    async def _spend(self, asked: Mapping[str, Any]) -> dict[str, Any]:
        words = {
            k: str(asked.get(k) or "")
            for k in ("answer", "client", "verifier", "redirect")
        }
        return _pair(
            self.access.spend(
                words["answer"],
                client=words["client"],
                verifier=words["verifier"],
                redirect=words["redirect"],
            )
        )

    async def _renew(self, asked: Mapping[str, Any]) -> dict[str, Any]:
        return _pair(
            self.access.renew(
                str(asked.get("refresh") or ""), client=str(asked.get("client") or "")
            )
        )

    async def _revoke(self, asked: Mapping[str, Any]) -> dict[str, Any]:
        self.access.revoke(str(asked.get("token") or ""))
        return {}

    @contextlib.contextmanager
    def _as(self, held: Held) -> Any:
        """Let the tools run for the connection `held`."""
        access, changes = self.access, iter(lambda: os.urandom(8).hex(), None)
        token = CURRENT.set(
            Reach(
                held.name,
                held.projects,
                lambda ids: access.use(held.name, "read", ids, held.reads),
                lambda: access.use(held.name, "write", [next(changes)], WRITES),
                lambda project: access.give(held, project),
            )
        )
        try:
            yield
        finally:
            CURRENT.reset(token)

    # -- what was removed ------------------------------------------------------

    def _leave(self, memory_id: str) -> str:
        due = datetime.datetime.fromtimestamp(self.access.leave(memory_id))
        return f"{due:%b} {due.day}"

    async def sweep(self) -> list[str]:
        """Erase the texts whose time has come and which nobody brought back."""
        erased = []
        for memory_id in self.access.due():
            if await self._workers.run(functools.partial(_erase, memory_id)):
                erased.append(memory_id)
            self.access.left(memory_id)
        return erased

    # -- the socket -----------------------------------------------------------

    async def _serve_one(
        self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
        try:
            async with asyncio.timeout(_ASKED_SECONDS):
                asked = await receive(reader, MAX_ASKED)
            await send(writer, await self.answer(asked))
        except (OSError, ValueError, EOFError, TimeoutError, RecursionError):
            pass
        finally:
            writer.close()

    async def run(self, path: Path, ready: asyncio.Event | None = None) -> None:
        """Answer on the socket at `path` until cancelled."""
        if not path.parent.exists():
            ensure_owner_only_dir(path.parent)
        _clear(path)
        before = os.umask(0o117)
        try:
            server = await asyncio.start_unix_server(
                self._serve_one, str(path), limit=MAX_ASKED
            )
        finally:
            os.umask(before)
        try:
            async with server:
                if ready is not None:
                    ready.set()
                while True:
                    try:
                        await self.sweep()
                    except Exception:
                        log.exception("erasing what was removed failed; tried again")
                    await asyncio.sleep(SWEEP_SECONDS)
        finally:
            path.unlink(missing_ok=True)
            self.close()

    def close(self) -> None:
        self._workers.close()


def _clear(path: Path) -> None:
    """Take away the socket a killed service left; raise when one answers."""
    try:
        if not stat.S_ISSOCK(path.lstat().st_mode):
            raise ValueError(f"{path} is there and is no socket")
    except FileNotFoundError:
        return
    with socket.socket(socket.AF_UNIX) as probe:
        try:
            probe.connect(str(path))
        except OSError:
            path.unlink(missing_ok=True)
            return
    raise ValueError(f"another service answers on {path}")


def _erase(memory_id: str, store: Store) -> bool:
    try:
        store.get_tombstone(memory_id)
    except NotFoundError:
        return False
    store.forget([memory_id], missing_ok=True)
    return True


def _pair(tokens: tuple[str, str] | None) -> dict[str, Any]:
    if tokens is None:
        return {"error": "token"}
    return {"access": tokens[0], "refresh": tokens[1], "lasts": ACCESS_SECONDS}


def _failed(text: str) -> dict[str, Any]:
    return {
        "result": {"content": [{"type": "text", "text": text}], "isError": True},
    }


def _dumped(model: Any) -> dict[str, Any]:
    found: dict[str, Any] = model.model_dump(
        by_alias=True, mode="json", exclude_none=True
    )
    return found
