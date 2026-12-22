"""Fixtures: the daemon's four hook routes (``daemon_hooks.jsonl``,
ungated).

The native build reads them in
``native/crates/bettermemory-core/src/daemon_hooks.rs`` and
``outside_input.rs``. This pins `daemon`'s `_json_body`, `_cwd_of`,
`_posted`, `_text`, `_failed` and the routes `_add_session_start_route`,
`_add_prompt_route`, `_add_pre_tool_route` and `_add_stop_route`, and of
`outside_input` `is_outside_tool`, `OutsideSeen` and `note_pre_tool`.

A ``req`` row is one request through Starlette's TestClient over a real
`build_app` (a new store per file, token and port as below, server errors
answered as `ServerErrorMiddleware` answers them) to the route ``r`` with
the body ``b`` (text, or ``bx``: its bytes in hex). The bodies the routes
call are stand-ins scripted by ``s``:

- ``session_brief``, ``prompt_recall``: ``{"ret": fields}`` returns
  ``HookResult(stdout, surface, ids, chars, event_id=..., membership=...)``
  of the route's surface, ``{"raise": [class, message]}`` raises; the
  session brief's stand-in calls the real `recall.session_brief` where the
  session id is falsy (its first gate, which reads nothing);
- ``rule_check``: the real `rule_check.pre_tool_check`, with
  `checked_targets` answering one target and `find_rules` recording its
  arguments and then answering no rules (``"none"``) or raising;
- ``on_stop``: ``null`` returns None, ``{"ret": [action, batch,
  instruction]}`` a `StopStep`, ``{"raise": ...}`` raises;
- ``audit``: ``{"ret": value}`` returns it (a dict or null), or raises;
- ``hook_output``: absent runs the real `capture_hook.hook_output`, or
  raises; ``close_failed``: absent returns None, or raises.

A message is text, or its code points where it holds a surrogate.
``stopped``: the hook pool is stopped before the request. ``calls`` lists
each stand-in's call in order, as ``json.dumps`` of a dict (the call's
name in ``fn`` and its arguments; a `Path` as its `str`, the payload and
``posted`` as they arrived). ``reply``: the status, the content-type and
the body's text. ``logs``: the warnings `bettermemory.daemon` logged (a message holding
a surrogate as its code points). ``outside``:
`OUTSIDE.tools(store.path, session)` after
the request for each session the row names (the table is cleared before
each row).

An ``iot`` row is `is_outside_tool(name, tool_input)` (``i`` absent:
None); a ``seen`` row runs ``ops`` (``[store, session, tool]`` notes) on a
new `OutsideSeen` and records ``tools(store, session)`` for each
``ask``.
"""

from __future__ import annotations

import builtins
import json
import logging
from collections.abc import Iterator, Mapping
from contextlib import contextmanager
from typing import Any
from unittest import mock

from starlette.testclient import TestClient

from bettermemory import capture_hook, daemon, hook, identity, outside_input, recall
from bettermemory import rule_check
from bettermemory.daemon import build_app
from bettermemory.recall_result import HookResult
from bettermemory.store import Store

from ._common import captured_by, has_surrogate, jsonl
from ._sandbox import world
from .gen_daemon import _config

TOKEN = "fixture-token-not-a-secret"
PORT = 7397
BASE = f"http://127.0.0.1:{PORT}"
AUTH = {"Authorization": f"Bearer {TOKEN}"}

SS = "/api/v1/hook/session-start"
PR = "/api/v1/hook/prompt"
PT = "/api/v1/hook/pre-tool"
ST = "/api/v1/hook/stop"


def _msg(text: str) -> str | list[int]:
    return [ord(c) for c in text] if has_surrogate(text) else text


def _unmsg(text: str | list[int]) -> str:
    return text if isinstance(text, str) else "".join(chr(c) for c in text)


def _raise(spec: list[Any]) -> None:
    cls = getattr(builtins, spec[0])
    raise cls(_unmsg(spec[1]))


def _d(value: Any) -> str:
    return json.dumps(value)


def _p(value: Any) -> str | None:
    return None if value is None else str(value)


class _Script:
    def __init__(self) -> None:
        self.s: dict[str, Any] = {}
        self.calls: list[str] = []

    def result(self, surface: str, spec: Mapping[str, Any]) -> HookResult:
        if "raise" in spec:
            _raise(spec["raise"])
        f = spec["ret"]
        return HookResult(
            stdout=_unmsg(f.get("stdout", "")),
            surface=surface,
            ids=tuple(f.get("ids", ())),
            chars=f.get("chars", 0),
            event_id=f.get("event_id"),
            membership=f.get("membership"),
        )


@contextmanager
def _app() -> Iterator[tuple[TestClient, _Script, list[Any], Store]]:
    script = _Script()
    real_brief = recall.session_brief
    real_output = capture_hook.hook_output
    pools: list[Any] = []

    class _Captured(daemon._Workers):
        def __init__(self, *a: Any, **k: Any) -> None:
            super().__init__(*a, **k)
            pools.append(self)

    def brief(**kw: Any) -> HookResult:
        if not kw["session_id"]:
            return real_brief(**kw)
        script.calls.append(
            _d(
                {
                    "fn": "session_brief",
                    **{
                        k: kw[k]
                        for k in (
                            "session_id",
                            "source",
                            "harness",
                            "transcript_path",
                            "agent_id",
                            "agent_type",
                        )
                    },
                    "cwd": _p(kw["cwd"]),
                    "posted": kw["posted"],
                }
            )
        )
        return script.result("session_brief", script.s["session_brief"])

    def prompt(**kw: Any) -> HookResult:
        script.calls.append(
            _d(
                {
                    "fn": "prompt_recall",
                    **{
                        k: kw[k]
                        for k in (
                            "prompt",
                            "session_id",
                            "harness",
                            "prompt_id",
                            "transcript_path",
                        )
                    },
                    "cwd": _p(kw["cwd"]),
                    "posted": kw["posted"],
                }
            )
        )
        return script.result("prompt_recall", script.s["prompt_recall"])

    seen_payload: list[Any] = []

    def targets(payload: Mapping[str, Any]) -> list[str]:
        seen_payload.append(dict(payload))
        return ["<target>"]

    def rules(store: Any, **kw: Any) -> list[Any]:
        script.calls.append(
            _d(
                {
                    "fn": "rule_check",
                    "payload": seen_payload.pop(),
                    "session_id": kw["session_id"],
                    "cwd": _p(kw["cwd"]),
                    "posted": kw["posted"],
                }
            )
        )
        spec = script.s["rule_check"]
        if spec != "none":
            _raise(spec["raise"])
        return []

    def on_stop(config: Any, store: Any, payload: Any) -> Any:
        script.calls.append(_d({"fn": "on_stop", "payload": payload}))
        spec = script.s.get("on_stop")
        if spec is None:
            return None
        if "raise" in spec:
            _raise(spec["raise"])
        action, batch, instruction = spec["ret"]
        return capture_hook.StopStep(
            action=action,
            batch=batch,
            instruction=None if instruction is None else _unmsg(instruction),
        )

    def audit(**kw: Any) -> Any:
        script.calls.append(
            _d(
                {
                    "fn": "audit_transcript",
                    "transcript_path": str(kw["transcript_path"]),
                    "session_id": kw["session_id"],
                    "cwd": _p(kw["cwd"]),
                    "dry_run": kw["dry_run"],
                    "assistant_message": kw["assistant_message"],
                    "harness": kw["harness"],
                    "prompt_id": kw["prompt_id"],
                    "posted": kw["posted"],
                }
            )
        )
        spec = script.s["audit"]
        if "raise" in spec:
            _raise(spec["raise"])
        return spec["ret"]

    def output(instruction: str) -> str:
        script.calls.append(_d({"fn": "hook_output", "instruction": instruction}))
        spec = script.s.get("hook_output")
        if spec is not None:
            _raise(spec["raise"])
        return real_output(instruction)

    def close_failed(store: Any, batch_id: str) -> None:
        script.calls.append(_d({"fn": "close_failed", "batch": batch_id}))
        spec = script.s.get("close_failed")
        if spec is not None:
            _raise(spec["raise"])

    patches: list[Any] = [
        mock.patch.object(daemon, "_Workers", _Captured),
        mock.patch.object(recall, "session_brief", brief),
        mock.patch.object(recall, "prompt_recall", prompt),
        mock.patch.object(rule_check, "checked_targets", targets),
        mock.patch.object(rule_check, "find_rules", rules),
        mock.patch.object(capture_hook, "on_stop", on_stop),
        mock.patch.object(hook, "audit_transcript", audit),
        mock.patch.object(capture_hook, "hook_output", output),
        mock.patch.object(capture_hook, "close_failed", close_failed),
    ]
    with world() as w:
        store = Store.create(w.memory_dir / "store", keys_dir=w.keys_dir)
        kept = identity._CURRENT.set(identity._CURRENT.get())
        try:
            for p in patches:
                p.start()
            app = build_app(
                config=_config(w),
                store=store,
                token=TOKEN,
                shutdown=lambda: None,
                version="0.0.0+fixture",
                port=PORT,
            )
            with TestClient(
                app, base_url=BASE, raise_server_exceptions=False
            ) as client:
                yield client, script, pools, store
        finally:
            for p in reversed(patches):
                p.stop()
            for pool in pools:
                pool.stop()
            store.close()
            identity._CURRENT.reset(kept)


def _j(value: Any) -> bytes:
    return json.dumps(value).encode()


_RET = {"ret": {"stdout": "a brief", "ids": ["m1", "m2"], "chars": 7, "event_id": "e1"}}
_FULL: dict[str, Any] = {
    "session_id": "s1",
    "source": "startup",
    "harness": "claude-code",
    "transcript_path": "/t/x.jsonl",
    "agent_id": "a1",
    "agent_type": "Explore",
    "cwd": "/w//x/./y/",
    "location": {"probe": 1},
    "machine": {"m": [1, 2]},
    "answers": [],
    "prompt": "hello there",
    "prompt_id": "p1",
    "extra": None,
}

#: (case, route, body bytes, script, sessions to read off OUTSIDE)
Case = tuple[str, str, bytes | list[tuple[str, int]], dict[str, Any], list[str]]


def _brief_cases() -> list[Case]:
    raise_ = {"session_brief": {"raise": ["ValueError", "boom"]}}
    return [
        ("ss.empty_body", SS, b"", {}, []),
        ("ss.not_json", SS, b"not json", {}, []),
        ("ss.list", SS, b"[1, 2]", {}, []),
        ("ss.blank_session", SS, _j({"session_id": ""}), {}, []),
        ("ss.int_session", SS, _j({"session_id": 5}), {}, []),
        ("ss.dup_last_blank", SS, b'{"session_id": "a", "session_id": ""}', {}, []),
        ("ss.deep", SS, [("[", 100000)], {}, []),
        (
            "ss.huge_int",
            SS,
            [('{"session_id": "s", "x": ', 1), ("9", 5000), ("}", 1)],
            {},
            [],
        ),
        ("ss.bad_utf8", SS, b'{"session_id": "\xff"}', {}, []),
        ("ss.full", SS, _j(_FULL), {"session_brief": _RET}, []),
        (
            "ss.utf16",
            SS,
            '{"session_id": "s16", "cwd": "rel/p"}'.encode("utf-16"),
            {"session_brief": _RET},
            [],
        ),
        (
            "ss.utf8_bom",
            SS,
            b"\xef\xbb\xbf" + _j({"session_id": "s8"}),
            {"session_brief": _RET},
            [],
        ),
        (
            "ss.non_str_fields",
            SS,
            _j(
                {
                    "session_id": "s",
                    "source": 1,
                    "harness": "",
                    "cwd": ["/x"],
                    "location": "l",
                    "answers": {},
                }
            ),
            {"session_brief": _RET},
            [],
        ),
        (
            "ss.control_token",
            SS,
            _j({"session_id": "s"}),
            {"session_brief": {"ret": {"stdout": "x<|im_start|>y", "chars": 14}}},
            [],
        ),
        (
            "ss.control_token_chars_other",
            SS,
            _j({"session_id": "s"}),
            {"session_brief": {"ret": {"stdout": "x<|im_start|>y", "chars": 3}}},
            [],
        ),
        (
            "ss.membership",
            SS,
            _j({"session_id": "s"}),
            {"session_brief": {"ret": {"membership": {"ask": {"q": 1}}}}},
            [],
        ),
        (
            "ss.membership_empty",
            SS,
            _j({"session_id": "s"}),
            {"session_brief": {"ret": {"membership": {}}}},
            [],
        ),
        (
            "ss.non_ascii",
            SS,
            _j({"session_id": "s\u00e9"}),
            {"session_brief": {"ret": {"stdout": "caf\u00e9 \u2603", "chars": 6}}},
            [],
        ),
        ("ss.raises", SS, _j({"session_id": "s"}), raise_, []),
        (
            "ss.raises_key",
            SS,
            _j({"session_id": "s"}),
            {"session_brief": {"raise": ["KeyError", "k"]}},
            [],
        ),
        (
            "ss.raises_surrogate",
            SS,
            _j({"session_id": "s"}),
            {"session_brief": {"raise": ["ValueError", [0x61, 0xD800]]}},
            [],
        ),
        (
            "ss.stdout_surrogate",
            SS,
            _j({"session_id": "s"}),
            {"session_brief": {"ret": {"stdout": [0xDC80]}}},
            [],
        ),
        ("ss.stopped", SS, _j({"session_id": "s"}), {**raise_, "stopped": True}, []),
        ("ss.stopped_no_session", SS, b"{}", {"stopped": True}, []),
    ]


def _prompt_cases() -> list[Case]:
    ret = {"prompt_recall": {"ret": {"stdout": "pointers", "ids": ["m9"], "chars": 8}}}
    return [
        ("pr.empty", PR, b"{}", {}, []),
        ("pr.no_prompt", PR, _j({"session_id": "s"}), {}, []),
        ("pr.blank_prompt", PR, _j({"session_id": "s", "prompt": ""}), {}, []),
        ("pr.prompt_not_str", PR, _j({"session_id": "s", "prompt": 3}), {}, []),
        ("pr.no_session", PR, _j({"prompt": "p"}), {}, []),
        ("pr.zero_session", PR, _j({"prompt": "p", "session_id": 0}), {}, []),
        ("pr.empty_list_session", PR, _j({"prompt": "p", "session_id": []}), {}, []),
        ("pr.missing_stopped", PR, b"{}", {"stopped": True}, []),
        ("pr.full", PR, _j(_FULL), ret, []),
        ("pr.int_session", PR, _j({"prompt": "p", "session_id": 42}), ret, []),
        ("pr.list_session", PR, _j({"prompt": "p", "session_id": [1, "a"]}), ret, []),
        (
            "pr.dict_session",
            PR,
            _j({"prompt": "p", "session_id": {"k": None}}),
            ret,
            [],
        ),
        ("pr.float_session", PR, _j({"prompt": "p", "session_id": 1.5}), ret, []),
        ("pr.true_session", PR, _j({"prompt": "p", "session_id": True}), ret, []),
        (
            "pr.surrogate_prompt",
            PR,
            b'{"prompt": "a\\ud800", "session_id": "s"}',
            ret,
            [],
        ),
        (
            "pr.raises",
            PR,
            _j({"prompt": "p", "session_id": "s"}),
            {"prompt_recall": {"raise": ["OSError", "disk"]}},
            [],
        ),
        (
            "pr.stopped",
            PR,
            _j({"prompt": "p", "session_id": "s"}),
            {**ret, "stopped": True},
            [],
        ),
    ]


def _tool(name: Any, session: Any = "s", **extra: Any) -> bytes:
    body: dict[str, Any] = {"tool_name": name, **extra}
    if session is not None:
        body["session_id"] = session
    return _j(body)


def _pre_tool_cases() -> list[Case]:
    none = {"rule_check": "none"}
    return [
        ("pt.no_session", PT, _tool("Write", None), none, []),
        ("pt.zero_session", PT, _tool("Write", 0), none, []),
        ("pt.web_fetch", PT, _tool("WebFetch"), none, ["s"]),
        ("pt.web_search_no_session", PT, _tool("WebSearch", None), none, ["s"]),
        ("pt.web_int_session", PT, _tool("WebFetch", 5), none, ["s", "5"]),
        ("pt.other_mcp", PT, _tool("mcp__other__read"), none, ["s"]),
        ("pt.own_mcp", PT, _tool("mcp__bettermemory__memory_write"), none, ["s"]),
        ("pt.plugin_mcp", PT, _tool("mcp__plugin_bettermemory_bm-1__x"), none, ["s"]),
        ("pt.plugin_mcp_bare", PT, _tool("mcp__plugin_bettermemory___x"), none, ["s"]),
        (
            "pt.plugin_mcp_bad_char",
            PT,
            _tool("mcp__plugin_bettermemory_a.b__x"),
            none,
            ["s"],
        ),
        ("pt.mcp_no_sep", PT, _tool("mcp__other"), none, ["s"]),
        ("pt.mcp_empty_server", PT, _tool("mcp____x"), none, ["s"]),
        (
            "pt.resource_own",
            PT,
            _tool("ReadMcpResourceTool", tool_input={"server": "bettermemory"}),
            none,
            ["s"],
        ),
        (
            "pt.resource_plugin",
            PT,
            _tool(
                "ListMcpResourcesTool", tool_input={"server": "plugin_bettermemory_x"}
            ),
            none,
            ["s"],
        ),
        (
            "pt.resource_other",
            PT,
            _tool("ReadMcpResourceTool", tool_input={"server": "web"}),
            none,
            ["s"],
        ),
        ("pt.resource_no_input", PT, _tool("ReadMcpResourceTool"), none, ["s"]),
        (
            "pt.resource_list_input",
            PT,
            _tool("ReadMcpResourceTool", tool_input=["bettermemory"]),
            none,
            ["s"],
        ),
        (
            "pt.resource_int_server",
            PT,
            _tool("ReadMcpResourceTool", tool_input={"server": 1}),
            none,
            ["s"],
        ),
        ("pt.name_not_str", PT, _tool(["WebFetch"]), none, ["s"]),
        ("pt.no_name", PT, _j({"session_id": "s"}), none, ["s"]),
        (
            "pt.write",
            PT,
            _j(
                {
                    "session_id": "s",
                    "tool_name": "Write",
                    "tool_input": {"file_path": "/x"},
                    "cwd": "/w/",
                    "machine": {"id": 1},
                }
            ),
            none,
            ["s"],
        ),
        ("pt.dict_session", PT, _tool("Edit", {"a": 1}), none, []),
        (
            "pt.raises",
            PT,
            _tool("Write"),
            {"rule_check": {"raise": ["ValueError", "no rules"]}},
            [],
        ),
        ("pt.stopped", PT, _tool("WebFetch"), {**none, "stopped": True}, ["s"]),
        ("pt.empty_body", PT, b"", none, []),
    ]


def _stop(**fields: Any) -> bytes:
    return _j({"transcript_path": "/t//x.jsonl", "session_id": "s", **fields})


def _stop_cases() -> list[Case]:
    res = {"threshold_rule": "r1", "z": 1, "a": [True, None]}
    audit = {"audit": {"ret": res}}
    raise_ = {"raise": ["RuntimeError", "audit broke"]}
    opened = ["opened", "b1", "save the turn"]
    return [
        ("st.empty", ST, b"{}", {}, []),
        (
            "st.blank_transcript",
            ST,
            _j({"transcript_path": "", "session_id": "s"}),
            {},
            [],
        ),
        ("st.zero_session", ST, _j({"transcript_path": "/t", "session_id": 0}), {}, []),
        ("st.no_session", ST, _j({"transcript_path": "/t"}), {}, []),
        ("st.empty_stopped", ST, b"{}", {"stopped": True}, []),
        (
            "st.audit",
            ST,
            _stop(),
            {"audit": {"ret": {"a": "\u00e9", "threshold_rule": 3}}},
            [],
        ),
        ("st.audit_loud", ST, _stop(quiet=False), audit, []),
        ("st.audit_quiet_zero", ST, _stop(quiet=0), audit, []),
        ("st.audit_quiet_text", ST, _stop(quiet="no"), audit, []),
        ("st.audit_quiet_null", ST, _stop(quiet=None), audit, []),
        ("st.audit_none", ST, _stop(quiet=False), {"audit": {"ret": None}}, []),
        (
            "st.audit_no_rule",
            ST,
            _stop(quiet=False),
            {"audit": {"ret": {"k": [1, 2.5]}}},
            [],
        ),
        (
            "st.fields",
            ST,
            _stop(
                dry_run="yes",
                cwd="/c//d",
                last_assistant_message="done",
                harness="codex",
                prompt_id="p7",
                location={"x": 1},
                answers={"a": True},
            ),
            audit,
            [],
        ),
        ("st.dry_run_zero", ST, _stop(dry_run=0, last_assistant_message=""), audit, []),
        (
            "st.list_transcript",
            ST,
            _j({"transcript_path": ["a", 1], "session_id": 7}),
            audit,
            [],
        ),
        (
            "st.int_transcript",
            ST,
            _j({"transcript_path": 12, "session_id": 1.0}),
            audit,
            [],
        ),
        (
            "st.capture_raises",
            ST,
            _stop(),
            {**audit, "on_stop": {"raise": ["ValueError", "cap"]}},
            [],
        ),
        ("st.settled", ST, _stop(), {"on_stop": {"ret": ["settled", "b0", None]}}, []),
        (
            "st.settled_instruction",
            ST,
            _stop(),
            {"on_stop": {"ret": ["settled", "b0", "go on"]}},
            [],
        ),
        ("st.opened", ST, _stop(), {**audit, "on_stop": {"ret": opened}}, []),
        (
            "st.opened_audit_raises",
            ST,
            _stop(),
            {"audit": raise_, "on_stop": {"ret": opened}},
            [],
        ),
        (
            "st.no_instruction_audit_raises",
            ST,
            _stop(),
            {"audit": raise_, "on_stop": {"ret": ["interrupted", "b2", None]}},
            [],
        ),
        ("st.audit_raises", ST, _stop(), {"audit": raise_}, []),
        (
            "st.output_raises",
            ST,
            _stop(),
            {
                **audit,
                "on_stop": {"ret": opened},
                "hook_output": {"raise": ["TypeError", "t"]},
            },
            [],
        ),
        (
            "st.output_and_close_raise",
            ST,
            _stop(),
            {
                **audit,
                "on_stop": {"ret": opened},
                "hook_output": {"raise": ["TypeError", "t"]},
                "close_failed": {"raise": ["OSError", "c"]},
            },
            [],
        ),
        (
            "st.instruction_non_ascii",
            ST,
            _stop(),
            {
                "audit": {"ret": None},
                "on_stop": {"ret": ["opened", "b3", "\u00e9 [x]"]},
            },
            [],
        ),
        ("st.stopped", ST, _stop(), {**audit, "stopped": True}, []),
        (
            "st.audit_surrogate",
            ST,
            _stop(quiet=False),
            {"audit": {"ret": {"s": "\udc80"}}},
            [],
        ),
    ]


def _body_field(body: bytes | list[tuple[str, int]]) -> tuple[bytes, dict[str, Any]]:
    """The body's bytes and its spelling: text, hex, or ASCII pieces."""
    if isinstance(body, list):
        joined = b"".join(t.encode("ascii") * n for t, n in body)
        return joined, {"bp": [list(p) for p in body]}
    try:
        return body, {"b": body.decode("ascii")}
    except UnicodeDecodeError:
        return body, {"bx": body.hex()}


class _Lines(logging.Handler):
    def __init__(self) -> None:
        super().__init__(logging.WARNING)
        self.lines: list[str] = []

    def emit(self, record: logging.LogRecord) -> None:
        self.lines.append(record.getMessage())


def _request_rows() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    cases = [*_brief_cases(), *_prompt_cases(), *_pre_tool_cases(), *_stop_cases()]
    for case, route, spelled, script, sessions in cases:
        body, field = _body_field(spelled)
        with _app() as (client, recorder, pools, store):
            recorder.s = script
            outside_input.OUTSIDE.clear()
            if script.get("stopped"):
                (hook_pool,) = [p for p in pools if p._name == "hook"]
                hook_pool.stop()
            handler = _Lines()
            with captured_by(logging.getLogger("bettermemory.daemon"), handler):
                response = client.post(route, content=body, headers=AUTH)
            reply = {
                "status": response.status_code,
                "type": response.headers.get("content-type"),
                "text": response.content.decode("utf-8"),
            }
            row: dict[str, Any] = {
                "k": "req",
                "case": case,
                "r": route,
                **field,
                "s": json.dumps({k: v for k, v in script.items() if k != "stopped"}),
                "stopped": bool(script.get("stopped")),
                "calls": list(recorder.calls),
                "reply": reply,
                "logs": [_msg(line) for line in handler.lines],
            }
            if sessions:
                row["outside"] = {
                    s: outside_input.OUTSIDE.tools(store.path, s) for s in sessions
                }
            rows.append(row)
    return rows


def _iot_rows() -> list[dict[str, Any]]:
    missing = object()
    cases: list[tuple[Any, Any]] = [
        ("WebFetch", missing),
        ("webfetch", missing),
        ("WebSearch", {"server": "bettermemory"}),
        (None, missing),
        (3, missing),
        ("mcp__a__b", missing),
        ("mcp__a__", missing),
        ("mcp__a", missing),
        ("mcp__bettermemory__", missing),
        ("mcp__bettermemory__x__y", missing),
        ("mcp__plugin_bettermemory__x", missing),
        ("mcp__plugin_bettermemory_Z9_-__t", missing),
        ("mcp__plugin_bettermemory_\u00e9__t", missing),
        ("mcp__plugin_bettermemoryx__t", missing),
        ("mcp___a__b", missing),
        ("MCP__a__b", missing),
        ("ReadMcpResourceTool", missing),
        ("ReadMcpResourceTool", None),
        ("ReadMcpResourceTool", {"server": "bettermemory"}),
        ("ReadMcpResourceTool", {"server": "plugin_bettermemory_"}),
        ("ReadMcpResourceTool", {"server": "plugin_bettermemory_q"}),
        ("ListMcpResourcesTool", {"server": ""}),
        ("ListMcpResourcesTool", {"server": None}),
        ("ListMcpResourcesTool", {"other": "bettermemory"}),
        ("ListMcpResourcesTool", "bettermemory"),
        ("Bash", missing),
        ("", missing),
    ]
    rows = []
    for name, tool_input in cases:
        row: dict[str, Any] = {"k": "iot", "n": name}
        if tool_input is missing:
            got = outside_input.is_outside_tool(name)
        else:
            row["i"] = tool_input
            got = outside_input.is_outside_tool(name, tool_input)
        row["r"] = got
        rows.append(row)
    return rows


def _seen_rows() -> list[dict[str, Any]]:
    scripts: list[tuple[str, list[list[str]], list[list[Any]]]] = [
        (
            "one",
            [["p", "s", "WebFetch"]],
            [["p", "s"], ["p", "t"], ["q", "s"], ["p", None], ["p", ""]],
        ),
        (
            "dedupe_order",
            [["p", "s", "b"], ["p", "s", "a"], ["p", "s", "b"]],
            [["p", "s"]],
        ),
        ("cap", [["p", "s", f"t{i}"] for i in range(12)], [["p", "s"]]),
        (
            "evict",
            [["p", f"s{i}", "x"] for i in range(501)],
            [["p", "s0"], ["p", "s1"], ["p", "s500"]],
        ),
        (
            "refresh",
            [["p", f"s{i}", "x"] for i in range(500)]
            + [["p", "s0", "y"], ["p", "s500", "x"]],
            [["p", "s0"], ["p", "s1"], ["p", "s2"]],
        ),
    ]
    rows = []
    for name, ops, asks in scripts:
        seen = outside_input.OutsideSeen()
        for store_path, session, tool in ops:
            seen.note(store_path, session, tool)
        rows.append(
            {
                "k": "seen",
                "case": name,
                "ops": ops,
                "ask": asks,
                "r": [seen.tools(p, s) for p, s in asks],
            }
        )
    return rows


def generate() -> dict[str, bytes]:
    rows = [*_request_rows(), *_iot_rows(), *_seen_rows()]
    header = {
        "fixture": "daemon_hooks",
        "count": len(rows),
        "token": TOKEN,
        "port": PORT,
        "stated_differences": [],
    }
    return {"daemon_hooks.jsonl": jsonl([header, *rows])}
