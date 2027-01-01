# bettermemory: Claude Code plugin

[bettermemory](https://github.com/0Mattias/bettermemory) for Claude Code. It
remembers your rules, your decisions and how your project works, and brings them
up when they matter.

## Install

```text
/plugin marketplace add 0Mattias/bettermemory
/plugin install bettermemory@bettermemory
```

Requires [`uv`](https://docs.astral.sh/uv/) on `$PATH`; `uvx` fetches
bettermemory from PyPI on first run. To use an installed binary
instead, run `uv tool install bettermemory` and set
`"command": "bettermemory"` and `"args": []` in `.mcp.json`. The hooks
in `hooks/hooks.json` still call `uvx`.

Coming from version 8? Your memories need importing once:
[Upgrade from 8 to 9](../docs/upgrading.md).

## Verify

Restart Claude Code and say "Remember that I like short answers with code I can
run." It saves that with `memory_write`, without asking you to confirm. Start a
new session in the same project, and it knows.

## What it adds

It adds the MCP server ([`.mcp.json`](.mcp.json)), the memory policy as
a skill ([`skills/bettermemory/SKILL.md`](skills/bettermemory/SKILL.md)),
and hooks on five events ([`hooks/hooks.json`](hooks/hooks.json)). The
SessionStart hook prints your rules and the project's current values
whole; the UserPromptSubmit hook prints pointers, never bodies.
All of them run the plugin's own version of bettermemory. A hook that
cannot run (no `uvx`, no network on first use) shows as a failed hook
and never blocks the turn.

- SessionStart: the session brief, in at most 6,000 characters: every rule
  that applies in the project, the project's current values (the memories
  in a `key:` scope), then up to eight recent memories by their first
  sentences. After a compaction and in a resumed session, the rules alone.
  `[behavior] session_brief = false` turns it off.
- SubagentStart: the rules, for each subagent.
- UserPromptSubmit: up to three pointers to this project's memories
  that match the prompt. `[behavior] prompt_recall` takes `project`
  (the default), `everywhere` or `off`.
- Stop: settles what the turn showed and used. With
  `[capture] stop_checkpoint = true` in `config.toml`, it also asks the
  model to save what each 12,000 tokens of conversation established;
  `bettermemory capture review` and `capture undo` manage the batches.
- PreToolUse: before a call that writes a prose file or a file outside
  the worktree, the stored rules on where such files go are shown to the
  model once, and the repeated call goes through. Before a call that
  reads outside content (the web, another MCP server), it notes that the
  session has read some. What that session saves afterwards, your own
  rules too, waits for you: a search finds it, but no session opens with
  it until you run `uvx bettermemory@latest outside confirm ID` in a
  terminal (`uvx bettermemory@latest outside list` names what waits).

## Troubleshooting

```sh
uvx bettermemory@latest doctor
```

It checks the setup and gives a fix for anything that's wrong. If the tools
still don't appear, `claude mcp list` says whether Claude Code can reach
bettermemory.

If the tools fail in one window only and both of these say all is well, that
window has lost its connection. Close it and open it again. Your memories are
safe; only what that window tried to save in the meantime is missing.

## Uninstall

Run `uvx bettermemory@latest down` first to stop the daemon, then:

```text
/plugin uninstall bettermemory@bettermemory
```

This removes the server registration, the skill and the hooks.
Your memories stay in `~/.claude-memory/`. Your settings and the key that signs
the store stay in the folders that `uvx bettermemory@latest config path` prints.
Delete them yourself if you want them gone.

## Other clients

The plugin is the Claude Code wrapper around the same MCP server. For
Claude Desktop, Cursor, Cline, Hermes Agent, Continue or any other MCP
client, see [docs/installation.md](../docs/installation.md) and
[docs/clients.md](../docs/clients.md).

## License

MIT. See [LICENSE](../LICENSE).
