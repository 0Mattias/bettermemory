<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/0Mattias/bettermemory/main/docs/assets/banner.svg">
    <img src="https://raw.githubusercontent.com/0Mattias/bettermemory/main/docs/assets/banner-night.svg" alt="bettermemory" width="100%">
  </picture>
</p>

<h1 align="center">Memory for your coding agent</h1>

<p align="center">Local, Lightweight, Free</p>

<p align="center">
  <a href="https://pypi.org/project/bettermemory/"><img src="https://img.shields.io/pypi/v/bettermemory.svg" alt="PyPI"></a>
  <a href="https://github.com/0Mattias/bettermemory/actions/workflows/ci.yml"><img src="https://github.com/0Mattias/bettermemory/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://www.python.org/downloads/"><img src="https://img.shields.io/badge/python-3.11%20to%203.14-blue.svg" alt="Python 3.11 to 3.14"></a>
  <a href="https://github.com/0Mattias/bettermemory/blob/main/LICENSE"><img src="https://img.shields.io/badge/License-MIT-yellow.svg" alt="MIT"></a>
  <a href="https://glama.ai/mcp/servers/0Mattias/bettermemory"><img src="https://glama.ai/mcp/servers/0Mattias/bettermemory/badges/score.svg" alt="bettermemory MCP server"></a>
</p>

<!-- mcp-name: io.github.0Mattias/bettermemory -->

Your coding agent forgets everything when a session ends. bettermemory
keeps what matters for the next one: your rules, your decisions and how
your project works.

## Install

Paste this into Claude Code, Codex, Cursor, Gemini, Copilot, Cline or
any other AI agent:

```text
Install bettermemory for me: https://github.com/0Mattias/bettermemory
```

Your agent sets it up, then asks you to restart it.

<details>
<summary>Rather do it yourself?</summary>

**Claude Code**, with [uv](https://docs.astral.sh/uv/) installed. Type
these, then restart Claude Code:

```text
/plugin marketplace add 0Mattias/bettermemory
/plugin install bettermemory@bettermemory
```

**Claude Desktop, Cursor, Cline or Hermes.** Run these in a terminal,
then restart the app:

```sh
uv tool install bettermemory
bettermemory init --client cursor    # or claude-desktop, cline, hermes
```

**Anything else.** `bettermemory init` prints the entry to paste into
your app's MCP settings.

</details>

**Coming from version 8?** Your memories need importing once.
[Upgrade from 8 to 9][upgrading] has the steps.

## Why you'll want it

- **It remembers.** Your preferences, your decisions, how your project
  works. No more explaining it all again. On Claude Code, each session
  opens with your rules and recent memories. <!-- reread: one-call save -->
- **It says when a note is out of date.** If a memory names a file that's
  gone from your project, the agent is told before it relies on it.
  <!-- reread: five tools -->
- **It knows who said it.** What you said and what the agent worked out
  are kept apart, so a guess doesn't come back as your word.
- **It forgets when you ask.** The text is erased from the store and its
  history, for good.
- **It's yours.** One file on your own computer. No account, no cloud,
  no subscription. Free and open source. <!-- reread: sync -->

## Using it

Just work. Your agent decides what's worth keeping and brings it back
when it matters. A few things you can say if you like:

- *"Remember that we never deploy on Fridays."*
- *"What do you remember about this project?"*
- *"Forget what you saved about the old login flow."*

A memory belongs to the project you were in when it was saved, in every
clone and worktree of it. <!-- reread: crowd fixes -->

Want to see it catch an out-of-date note? Run `uvx bettermemory try`. It
uses a throwaway store and needs no setup.

## If something's off

```sh
bettermemory doctor
```

It checks the whole setup and gives a fix for anything that's wrong. With
the Claude Code plugin, that's `uvx bettermemory@latest doctor`.

---

## For the agent doing the install

The user asked you to set this up. Every step is safe to run again.

1. **Look for version 8 first.** If `~/.claude-memory` holds `.md` files
   and no `memory.sqlite`, follow [Upgrade from 8 to 9][upgrading]
   instead of these steps. The server won't start until the import is done.

2. **Make sure [uv](https://docs.astral.sh/uv/) is installed**
   (`uv --version`). If it isn't, show the user uv's own install page.

3. **Claude Code:** install the plugin, then go to step 5.

   ```sh
   claude plugin marketplace add 0Mattias/bettermemory
   claude plugin install bettermemory@bettermemory
   ```

   If you can't run `claude`, ask the user to type the two `/plugin`
   commands above.

4. **Any other client:**

   ```sh
   uv tool install bettermemory
   bettermemory init --client <client>
   ```

   `<client>` is `claude-desktop`, `cursor`, `cline` or `hermes`. For any
   other, plain `bettermemory init` prints the entry and where it usually
   goes. Continue needs an entry written by hand: [clients][clients-continue].
   `pipx install bettermemory` works too (Python 3.11 to 3.14).

5. **Check it:** `bettermemory doctor`, or `uvx bettermemory@latest doctor`
   with the plugin. Fix anything marked `fail`.

6. **Ask the user to restart the client.** You should then have tools
   named `memory_search`, `memory_write` and so on.
   <!-- reread: five tools -->

The server tells you how to use the tools. The full contract is in
[docs/api.md][api].

## More

- [Setup for each app][clients] and [installation in detail][installation]
- [How it works][internals] and [every tool and command][api]
- [What it protects against][security]
- [Benchmarks, misses included][bench]
- [Running it for a team][operations]
- [Release notes][changelog] and [contributing][contributing]

MIT licensed, see [LICENSE][license].

[api]: https://github.com/0Mattias/bettermemory/blob/v9/docs/api.md
[bench]: https://github.com/0Mattias/bettermemory/tree/v9/bench
[changelog]: https://github.com/0Mattias/bettermemory/blob/v9/CHANGELOG.md
[clients]: https://github.com/0Mattias/bettermemory/blob/v9/docs/clients.md
[clients-continue]: https://github.com/0Mattias/bettermemory/blob/v9/docs/clients.md#continue-legacy-shape-see-caveat
[contributing]: https://github.com/0Mattias/bettermemory/blob/v9/CONTRIBUTING.md
[installation]: https://github.com/0Mattias/bettermemory/blob/v9/docs/installation.md
[internals]: https://github.com/0Mattias/bettermemory/blob/v9/docs/internals.md
[license]: https://github.com/0Mattias/bettermemory/blob/v9/LICENSE
[operations]: https://github.com/0Mattias/bettermemory/blob/v9/docs/operations.md
[security]: https://github.com/0Mattias/bettermemory/blob/v9/SECURITY.md
[upgrading]: https://github.com/0Mattias/bettermemory/blob/v9/docs/upgrading.md
