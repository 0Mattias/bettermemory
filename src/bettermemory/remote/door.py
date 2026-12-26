"""The door: the process the internet talks to.

It speaks MCP and OAuth over HTTP and holds nothing: no store, no key, no list
of who may connect. What it is asked it hands on, with the token it came with,
to the service on this machine (`service.py`), which decides. It writes no
file, opens no address an app names, and says nothing about itself to a caller
without a token.

An app connects like this. It registers, which only gives it back its own
return address as a client id. It opens `/authorize`, whose page has one
field, the code from `bettermemory remote connect`. A right code sends the
browser back to the app, which gets its tokens at `/token`.
"""

from __future__ import annotations

import asyncio
import base64
import hashlib
import hmac
import html
import json
import re
import secrets
from collections.abc import Awaitable, Callable, Mapping
from contextvars import ContextVar
from pathlib import Path
from typing import Any
from urllib.parse import parse_qsl, urlencode, urlsplit

from mcp import types
from mcp.server.lowlevel import Server
from mcp.server.transport_security import TransportSecuritySettings
from starlette.applications import Starlette
from starlette.requests import Request
from starlette.responses import (
    HTMLResponse,
    JSONResponse,
    RedirectResponse,
    Response,
)
from starlette.types import Message, Receive, Scope, Send

from .wire import Refused, allowed_redirect, ask

__all__ = ["Door"]

MAX_BODY = 256 * 1024
BODY_SECONDS = 10.0
_MCP = "/mcp"
_TOKEN: ContextVar[str] = ContextVar("bettermemory_door_token", default="")
_INTRO: ContextVar[str | None] = ContextVar("bettermemory_door_intro", default=None)

Endpoint = Callable[[Request], Awaitable[Response]]


class _Server(Server[Any]):
    """The SDK's server, whose instructions are those of the caller."""

    @property
    def instructions(self) -> str | None:
        return _INTRO.get()

    @instructions.setter
    def instructions(self, _value: str | None) -> None:
        pass


class Door:
    """The ASGI app at `url`, asking the service at `socket`."""

    def __init__(
        self, *, url: str, socket: Path, redirects: tuple[str, ...] = ()
    ) -> None:
        self.url = _checked(url)
        self.socket = socket
        self.redirects = redirects
        self.host = urlsplit(self.url).netloc
        self._mcp = self._framing()
        self._routes: dict[tuple[str, str], Endpoint] = {
            ("GET", "/.well-known/oauth-protected-resource"): self._resource,
            ("GET", f"/.well-known/oauth-protected-resource{_MCP}"): self._resource,
            ("GET", "/.well-known/oauth-authorization-server"): self._server,
            ("GET", f"/.well-known/oauth-authorization-server{_MCP}"): self._server,
            ("POST", "/register"): self._register,
            ("GET", "/authorize"): self._authorize,
            ("POST", "/connect"): self._connect,
            ("POST", "/token"): self._token,
            ("POST", "/revoke"): self._revoke,
        }

    # -- HTTP -----------------------------------------------------------------

    async def __call__(self, scope: Scope, receive: Receive, send: Send) -> None:
        if scope["type"] == "lifespan":
            await self._mcp(scope, receive, send)
            return
        if scope["type"] != "http":
            return
        host = dict(scope["headers"]).get(b"host", b"").decode("latin-1")
        path, method = scope["path"], scope["method"]
        endpoint = self._routes.get((method, path))
        if host != self.host or (path != _MCP and endpoint is None):
            await Response(status_code=404)(scope, receive, send)
            return
        body = await _body(receive)
        if body is None:
            await Response(status_code=413)(scope, receive, send)
            return
        again = _replayed(body, receive)
        try:
            if endpoint is None:
                await self._guarded(scope, again, send)
            else:
                response = await endpoint(Request(scope, again))
                response.headers.setdefault("Cache-Control", "no-store")
                await response(scope, again, send)
        except Refused:
            await _busy()(scope, receive, send)

    async def _guarded(self, scope: Scope, receive: Receive, send: Send) -> None:
        """An MCP request, passed on when its token counts."""
        said = dict(scope["headers"]).get(b"authorization", b"").decode("latin-1")
        kind, _, token = said.partition(" ")
        token = token.strip()
        known = kind.casefold() == "bearer" and "name" in (
            await self._ask("who", token=token) if token else {}
        )
        if not known:
            meta = f"{self.url}/.well-known/oauth-protected-resource{_MCP}"
            error = 'error="invalid_token", ' if token else ""
            await JSONResponse(
                {"error": "invalid_token"},
                401,
                {"WWW-Authenticate": f'Bearer {error}resource_metadata="{meta}"'},
            )(scope, receive, send)
            return
        if scope["method"] != "POST":
            # Nothing is ever sent unasked, so there is no stream to open.
            await Response(status_code=405, headers={"Allow": "POST"})(
                scope, receive, send
            )
            return
        _TOKEN.set(token)
        await self._mcp(scope, receive, send)

    async def _ask(self, op: str, **what: Any) -> dict[str, Any]:
        return await ask(self.socket, {"op": op, **what})

    # -- MCP ------------------------------------------------------------------

    def _framing(self) -> Starlette:
        from .. import __version__

        server = _Server(
            "bettermemory",
            version=__version__,
            on_list_tools=self._list_tools,
            on_call_tool=self._call_tool,
            get_tool_input_schema=lambda _name: None,
        )

        async def introduced(ctx: Any, call_next: Any) -> Any:
            if ctx.method in ("initialize", "server/discover"):
                found = await self._ask("intro", token=_TOKEN.get())
                _INTRO.set(found.get("text"))
            return await call_next(ctx)

        server.middleware = [introduced]
        return server.streamable_http_app(
            streamable_http_path=_MCP,
            json_response=True,
            stateless_http=True,
            max_request_body_size=MAX_BODY,
            transport_security=TransportSecuritySettings(
                enable_dns_rebinding_protection=True,
                allowed_hosts=[self.host],
                allowed_origins=["https://claude.ai", "https://claude.com"],
            ),
        )

    async def _list_tools(self, _ctx: Any, _params: Any) -> types.ListToolsResult:
        found = await self._ask("tools", token=_TOKEN.get())
        return types.ListToolsResult.model_validate({"tools": found.get("tools", [])})

    async def _call_tool(self, _ctx: Any, params: Any) -> types.CallToolResult:
        try:
            found = await self._ask(
                "call",
                token=_TOKEN.get(),
                tool=params.name,
                args=params.arguments or {},
            )
        except Refused:
            found = {}
        return types.CallToolResult.model_validate(
            found.get("result")
            or {
                "content": [
                    {
                        "type": "text",
                        "text": "the memory did not answer; try again in a minute, and "
                        "go on without it if it still does not",
                    }
                ],
                "isError": True,
            }
        )

    # -- OAuth ----------------------------------------------------------------

    async def _resource(self, _request: Request) -> Response:
        return JSONResponse(
            {
                "resource": f"{self.url}{_MCP}",
                "authorization_servers": [self.url],
                "scopes_supported": ["memory"],
                "bearer_methods_supported": ["header"],
            }
        )

    async def _server(self, _request: Request) -> Response:
        return JSONResponse(
            {
                "issuer": self.url,
                "authorization_endpoint": f"{self.url}/authorize",
                "token_endpoint": f"{self.url}/token",
                "registration_endpoint": f"{self.url}/register",
                "revocation_endpoint": f"{self.url}/revoke",
                "scopes_supported": ["memory"],
                "response_types_supported": ["code"],
                "grant_types_supported": ["authorization_code", "refresh_token"],
                "token_endpoint_auth_methods_supported": ["none"],
                "revocation_endpoint_auth_methods_supported": ["none"],
                "code_challenge_methods_supported": ["S256"],
                "authorization_response_iss_parameter_supported": True,
            }
        )

    async def _register(self, request: Request) -> Response:
        """Give an app its own return addresses back as its client id. Nothing
        is kept: the id is what it says, and no right."""
        try:
            asked = json.loads(await request.body())
            uris = asked["redirect_uris"]
            name = str(asked.get("client_name") or "")[:80]
        except (ValueError, TypeError, KeyError, RecursionError, AttributeError):
            return _wrong("invalid_client_metadata")
        if (
            not isinstance(uris, list)
            or not 0 < len(uris) <= 5
            or not all(
                isinstance(u, str) and allowed_redirect(u, self.redirects) for u in uris
            )
        ):
            return _wrong("invalid_redirect_uri")
        client = base64.urlsafe_b64encode(json.dumps(uris).encode()).decode()
        if len(client) > 2_000:
            return _wrong("invalid_redirect_uri")
        return JSONResponse(
            {
                "client_id": client.rstrip("="),
                "client_name": name,
                "redirect_uris": uris,
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none",
                "scope": "memory",
            },
            201,
        )

    def _asked(self, said: Mapping[str, str]) -> dict[str, str] | None:
        """The request a sign-in page is opened with, or None when the app may
        not be answered at all."""
        client, redirect = said.get("client_id", ""), said.get("redirect_uri", "")
        registered = _registered(client)
        if not redirect and len(registered) == 1:
            redirect = registered[0]
        if not allowed_redirect(redirect, self.redirects) or not any(
            _same(redirect, uri) for uri in registered
        ):
            return None
        return {
            "client_id": client,
            "redirect_uri": redirect,
            "state": said.get("state", "")[:2_000],
            "code_challenge": said.get("code_challenge", ""),
        }

    async def _authorize(self, request: Request) -> Response:
        said = request.query_params
        asked = self._asked(said)
        if asked is None:
            return _page("This link can't connect anything.", status=400)
        wrong = None
        if said.get("response_type") != "code":
            wrong = "unsupported_response_type"
        elif said.get("code_challenge_method") != "S256" or not _CHALLENGE.fullmatch(
            asked["code_challenge"]
        ):
            wrong = "invalid_request"
        elif said.get("resource", "").rstrip("/") not in (
            "",
            self.url,
            f"{self.url}{_MCP}",
        ):
            wrong = "invalid_target"
        if wrong:
            return self._back(asked, {"error": wrong})
        return self._form(asked)

    def _form(self, asked: Mapping[str, str], said: str = "") -> Response:
        """The page with the one field. What it posts back must come from the
        browser it was shown in."""
        nonce = secrets.token_urlsafe(24)
        parts = urlsplit(asked["redirect_uri"])
        app = "an app on this computer" if parts.scheme == "http" else parts.netloc
        fields = "".join(
            f'<input type="hidden" name="{k}" value="{html.escape(v)}">'
            for k, v in {**asked, "page": _digest(nonce)}.items()
        )
        page = _page(
            f"Connect {html.escape(app)} to your memory",
            f'<form method="post" action="/connect">{fields}'
            '<label for="code">The code your agent gave you</label>'
            '<input id="code" name="code" autocomplete="off" autocapitalize="characters" '
            'spellcheck="false" autofocus required maxlength="40" '
            'placeholder="ABCDE-FGH23-JKM45-NPQ67">'
            + (f'<p role="alert">{html.escape(said)}</p>' if said else "")
            + "<button>Connect</button></form>",
            answers_to=f"{parts.scheme}://{parts.netloc}",
        )
        page.set_cookie(
            _COOKIE, nonce, max_age=600, secure=True, httponly=True, samesite="lax"
        )
        return page

    async def _connect(self, request: Request) -> Response:
        said = await _fields(request)
        asked = self._asked(said)
        nonce = request.cookies.get(_COOKIE, "")
        if (
            asked is None
            or request.headers.get("origin") != self.url
            or not nonce
            or not hmac.compare_digest(
                _digest(nonce).encode(), said.get("page", "").encode()
            )
        ):
            return _page("This page is too old. Start again in the app.", status=400)
        found = await self._ask(
            "connect",
            code=said.get("code", ""),
            client=asked["client_id"],
            redirect=asked["redirect_uri"],
            challenge=asked["code_challenge"],
        )
        if "answer" not in found:
            return self._form(
                asked,
                "That code is wrong, used or older than an hour. Ask your agent for "
                "a new one.",
            )
        back = self._back(asked, {"code": found["answer"]})
        back.delete_cookie(_COOKIE, secure=True, httponly=True, samesite="lax")
        return back

    def _back(self, asked: Mapping[str, str], what: Mapping[str, str]) -> Response:
        query = {**what, "iss": self.url}
        if asked["state"]:
            query["state"] = asked["state"]
        return RedirectResponse(f"{asked['redirect_uri']}?{urlencode(query)}", 303)

    async def _token(self, request: Request) -> Response:
        said = await _fields(request)
        client = said.get("client_id", "")
        kind = said.get("grant_type")
        if kind == "authorization_code":
            found = await self._ask(
                "spend",
                answer=said.get("code", ""),
                client=client,
                verifier=said.get("code_verifier", ""),
                redirect=said.get("redirect_uri", "")
                or next(iter(_registered(client)), ""),
            )
        elif kind == "refresh_token":
            found = await self._ask(
                "renew", refresh=said.get("refresh_token", ""), client=client
            )
        else:
            return _wrong("unsupported_grant_type")
        if found.get("error") == "failed":
            return _busy()
        if "access" not in found:
            return _wrong("invalid_grant")
        return JSONResponse(
            {
                "access_token": found["access"],
                "token_type": "Bearer",
                "expires_in": found["lasts"],
                "refresh_token": found["refresh"],
                "scope": "memory",
            }
        )

    async def _revoke(self, request: Request) -> Response:
        said = await _fields(request)
        await self._ask("revoke", token=said.get("token", ""))
        return Response()


_CHALLENGE = re.compile(r"[A-Za-z0-9_-]{43}")
_COOKIE = "__Host-bettermemory"
_LOOPBACK = ("localhost", "127.0.0.1", "::1")


def _checked(url: str) -> str:
    """The address the door is reached at, as given and without a path."""
    url = url.rstrip("/")
    parts = urlsplit(url)
    local = parts.scheme == "http" and parts.hostname in _LOOPBACK
    if (
        not (parts.scheme == "https" or local)
        or not parts.netloc
        or parts.path
        or parts.query
        or parts.fragment
        or parts.username
        or url != url.lower()
    ):
        raise ValueError(
            "the address is https:// and the host's name, like https://memory.example.com"
        )
    return url


def _registered(client: str) -> list[str]:
    try:
        found = json.loads(base64.urlsafe_b64decode(client + "=" * (-len(client) % 4)))
    except (ValueError, RecursionError):
        return []
    return found if isinstance(found, list) else []


def _same(address: str, registered: Any) -> bool:
    """Whether `address` is the one registered; the port of an app on this
    computer changes from one start to the next (RFC 8252)."""
    if not isinstance(registered, str):
        return False
    if address == registered:
        return True
    a, b = urlsplit(address), urlsplit(registered)
    return (
        a.scheme == b.scheme == "http"
        and a.hostname == b.hostname
        and a.hostname in _LOOPBACK
        and a.path == b.path
    )


def _digest(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8", "surrogatepass")).hexdigest()


async def _body(receive: Receive) -> bytes | None:
    """The whole body, or None when it is too large or too slow."""
    body = b""
    try:
        async with asyncio.timeout(BODY_SECONDS):
            while True:
                message = await receive()
                if message["type"] != "http.request":
                    return None
                body += bytes(message.get("body", b""))
                if len(body) > MAX_BODY:
                    return None
                if not message.get("more_body"):
                    return body
    except TimeoutError:
        return None


def _replayed(body: bytes, receive: Receive) -> Receive:
    given = False

    async def again() -> Message:
        nonlocal given
        if given:
            return await receive()
        given = True
        return {"type": "http.request", "body": body, "more_body": False}

    return again


async def _fields(request: Request) -> dict[str, str]:
    """A posted form's fields; one given twice counts for nothing."""
    try:
        pairs = parse_qsl(
            (await request.body()).decode("utf-8"),
            keep_blank_values=True,
            max_num_fields=30,
        )
    except ValueError:
        return {}
    found = dict(pairs)
    return found if len(found) == len(pairs) else {}


def _wrong(error: str) -> Response:
    return JSONResponse({"error": error}, 400)


def _busy() -> Response:
    return JSONResponse(
        {"error": "temporarily_unavailable"}, 503, {"Retry-After": "30"}
    )


_STYLE = """
:root{color-scheme:light dark}
body{margin:0;min-height:100svh;display:grid;place-items:center;
font:17px/1.5 ui-sans-serif,system-ui,sans-serif;background:light-dark(#f7f7f5,#161615);
color:light-dark(#1c1c1a,#ecebe7)}
main{width:min(24rem,calc(100vw - 3rem))}
h1{font-size:1.35rem;line-height:1.3;font-weight:600;margin:0 0 1.5rem;text-wrap:balance}
label{display:block;margin:0 0 .5rem}
input{box-sizing:border-box;width:100%;padding:.75rem;font:1.05rem ui-monospace,monospace;
color:inherit;background:light-dark(#fff,#1f1f1d);border:1px solid light-dark(#b9b8b2,#55544f);
border-radius:.5rem}
button{margin-top:1rem;width:100%;padding:.75rem;font:inherit;font-weight:600;border:0;
border-radius:.5rem;background:light-dark(#1c1c1a,#ecebe7);color:light-dark(#f7f7f5,#161615);
cursor:pointer}
:focus-visible{outline:2px solid light-dark(#2f6f4f,#7cc49d);outline-offset:2px}
p{margin:.75rem 0 0;color:light-dark(#a3241b,#ff9d92)}
"""
_STYLE_HASH = base64.b64encode(hashlib.sha256(_STYLE.encode()).digest()).decode()


def _page(
    title: str, body: str = "", *, status: int = 200, answers_to: str = ""
) -> HTMLResponse:
    return HTMLResponse(
        '<!doctype html><html lang="en"><meta charset="utf-8">'
        '<meta name="viewport" content="width=device-width,initial-scale=1">'
        f"<title>{title}</title><style>{_STYLE}</style>"
        f"<main><h1>{title}</h1>{body}</main></html>",
        status,
        {
            "Content-Security-Policy": "default-src 'none'; "
            f"style-src 'sha256-{_STYLE_HASH}'; "
            f"form-action 'self' {answers_to}; frame-ancestors 'none'; base-uri 'none'",
            "Referrer-Policy": "same-origin",
            "X-Content-Type-Options": "nosniff",
            "Cache-Control": "no-store",
        },
    )
