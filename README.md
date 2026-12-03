<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/0Mattias/bettermemory/main/docs/assets/banner-night.svg">
    <img src="https://raw.githubusercontent.com/0Mattias/bettermemory/main/docs/assets/banner.svg" alt="bettermemory" width="100%">
  </picture>
</p>

<h1 align="center">Memory for your coding agent</h1>

<p align="center">Local, Lightweight, Free</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/0Mattias/bettermemory/main/docs/assets/works-with-night.svg">
    <img src="https://raw.githubusercontent.com/0Mattias/bettermemory/main/docs/assets/works-with.svg" alt="Works with Claude Code, Codex, Cursor, Gemini, Copilot and Cline" width="620">
  </picture>
</p>

<p align="center">
  <a href="https://pypi.org/project/bettermemory/"><img src="https://img.shields.io/pypi/v/bettermemory.svg" alt="PyPI"></a>
  <a href="https://github.com/0Mattias/bettermemory/actions/workflows/ci.yml"><img src="https://github.com/0Mattias/bettermemory/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-yellow.svg" alt="MIT"></a>
  <a href="https://glama.ai/mcp/servers/0Mattias/bettermemory"><img src="https://glama.ai/mcp/servers/0Mattias/bettermemory/badges/score.svg" alt="bettermemory MCP server"></a>
</p>

<!-- mcp-name: io.github.0Mattias/bettermemory -->

## Install

Paste this into Claude Code, Codex, Cursor, Gemini, Copilot, Cline, or any other AI agent:

```text
Install bettermemory for me: https://github.com/0Mattias/bettermemory
```

That's it. Your agent sets everything up, then asks you to restart it.

## Why you'll want it

- **It remembers.** Your preferences, your decisions, how your project
  works, where you left off yesterday. No more explaining it all again.
- **It doesn't make things up from old notes.** Before your agent uses
  a memory, bettermemory checks it against your actual code. If a file
  moved or changed, the agent is told, instead of confidently telling
  you something that stopped being true.
- **It stays out of your way.** Nothing to learn, no commands, no
  dashboard. Keep working the way you already do.
- **It's yours.** Plain files on your own computer. No account, no
  cloud, no subscription. Free and open source.

## Using it

Just work. Your agent decides what's worth keeping and brings it back
when it matters. A few things you can say if you like:

- *"Remember that I prefer short answers."*
- *"What do you remember about this project?"*
- *"Forget what you saved about the old login flow."*

Curious how it catches a stale memory? Ask your agent to run
`uvx bettermemory try` and show you.

---

## For the agent doing the install

The user asked you to set this up. Do every step yourself; each one is
safe to run again. The user only needs to act where a step says so.

1. **Claude Code.** Install the plugin and skip to step 4:

   ```sh
   claude plugin marketplace add 0Mattias/bettermemory
   claude plugin install bettermemory@bettermemory
   ```

   If the `claude` command isn't available to you, have the user type
   `/plugin marketplace add 0Mattias/bettermemory` and then
   `/plugin install bettermemory@bettermemory`.

2. **Any other client.** Make sure [`uv`](https://docs.astral.sh/uv/) is
   installed (`uv --version`). If it isn't, install it:
   `curl -LsSf https://astral.sh/uv/install.sh | sh` on macOS and Linux,
   `powershell -ExecutionPolicy ByPass -c "irm https://astral.sh/uv/install.ps1 | iex"`
   on Windows. Then:

   ```sh
   uv tool install bettermemory
   ```

   uv fetches a suitable Python by itself. `pipx install bettermemory`
   also works (Python 3.11 to 3.14).

3. **Connect it to the client:**

   ```sh
   bettermemory init --client <client>
   ```

   where `<client>` is `claude-desktop`, `cursor`, `cline`, `claude-code` or `hermes`.
   For any other MCP client, plain `bettermemory init` prints the config
   snippet and where it usually goes. Continue needs a hand-written entry,
   see [docs/clients.md][clients-continue].

4. **Check it:** `bettermemory doctor` exits 0 when everything is wired
   up, and prints a one-line fix for anything that isn't.

5. **Have the user restart the client**, then confirm by checking that
   tools starting with `memory_` are available to you.

Coming from Claude Code's built-in auto-memory? `bettermemory ingest`
imports those notes once. How to use the tools well is delivered to you
by the server itself; the full contract is in [docs/api.md][api].

## More

How it works, the storage format, every tool and setting:
[internals][internals]. Per-client setup: [clients][clients] and
[installation][installation]. Measured results: [eval results][eval-results]
and [bench][bench]. Release notes: [CHANGELOG][changelog]. Contributing:
[CONTRIBUTING][contributing].

MIT licensed, see [LICENSE][license].

[api]: https://github.com/0Mattias/bettermemory/blob/main/docs/api.md
[bench]: https://github.com/0Mattias/bettermemory/tree/main/bench
[changelog]: https://github.com/0Mattias/bettermemory/blob/main/CHANGELOG.md
[clients]: https://github.com/0Mattias/bettermemory/blob/main/docs/clients.md
[clients-continue]: https://github.com/0Mattias/bettermemory/blob/main/docs/clients.md#continue-legacy-shape--see-caveat
[contributing]: https://github.com/0Mattias/bettermemory/blob/main/CONTRIBUTING.md
[eval-results]: https://github.com/0Mattias/bettermemory/blob/main/docs/eval-results.md
[installation]: https://github.com/0Mattias/bettermemory/blob/main/docs/installation.md
[internals]: https://github.com/0Mattias/bettermemory/blob/main/docs/internals.md
[license]: https://github.com/0Mattias/bettermemory/blob/main/LICENSE
