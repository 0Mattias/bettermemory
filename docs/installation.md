# Installation

On Claude Code, use the [plugin](../plugin/README.md): it needs only
[uv](https://docs.astral.sh/uv/), and you can skip this page. Coming from
version 8, start with [Upgrade from 8 to 9](upgrading.md).

## 1. Install the package

```sh
uv tool install bettermemory
```

`pipx install bettermemory` works too, and so does `pip install bettermemory`
inside a virtual environment.

You need Python 3.11 to 3.14 (uv fetches one by itself) and git 2.34 or later
([why](operations.md#supported-git)). From a development clone:
`uv tool install .`.

## 2. Connect your app

```sh
bettermemory init --client cursor    # or claude-desktop, cline, hermes
```

It adds one entry to the app's config file. The only other thing it touches is
bettermemory's own entry from before 1.1, which it removes. Running it again is
safe. Then restart the app.

`--client claude-code` works too, but adds the tools alone. The plugin also
opens each session with your rules and recent memories.

For any other app, `bettermemory init` prints the entry to add. The app's own
docs say where it goes:

```json
{
  "mcpServers": {
    "bettermemory": {
      "type": "stdio",
      "command": "bettermemory",
      "args": [],
      "env": {}
    }
  }
}
```

`init` writes the full path of `bettermemory`, so apps that don't read your
`$PATH` find it too. `--print-only` shows the change without making it. A file
with comments or trailing commas isn't changed: add the entry by hand. Paths
and quirks for each app are in [clients.md](clients.md).

## 3. Check it

```sh
bettermemory doctor
```

It looks at the install, the store and your apps, changes nothing, and gives a
fix for anything that's wrong. It exits 0 when all is well, 1 when something
fails and 2 when there are only warnings.

Then ask your agent *"What memory tools do you have?"* It should name five,
`memory_search` among them. If it has none, run
`bettermemory up --foreground`, which prints what stops the server.

`bettermemory try` shows it catching an out-of-date memory, in a throwaway
store. `bettermemory config path` prints where your config, store and keys are.

### The background process

Your app starts `bettermemory`, which passes everything on to one small process
per store. That process starts on first use, listens only on this computer
(`127.0.0.1`), and serves every app and hook. `bettermemory status` shows it, and
`up` and `down` start and stop it. If it can't start, memory still works: the
command serves the store by itself and says so on stderr. Only when your
account can't write the store's folder is there no memory at all, and
`bettermemory doctor` says so.

Its state file and log, `daemon-<hash>.json` and `daemon-<hash>.log`, are in the
state directory that `config path` prints. An app that speaks streamable HTTP
can connect to `http://127.0.0.1:<port>/mcp` with the token from the state file.

## 4. Optional: long-form policy

The server's `instructions` block carries the core contract and lands
at the system-prompt level on every compliant client, so a fresh install
needs no prompt changes. For the full writing-discipline and
verification policy:

- **Claude Code**: install the [plugin](../plugin/README.md). Its skill
  ships the policy without Claude Code's `instructions` truncation, and
  its hooks carry the recall surface: the session brief at session
  start (your rules and the project's current values), up to three pointers per submitted prompt, the turn-end
  settlement of what was shown and retrieved, and the check of the
  stored rules before a file is written. Session capture,
  where the Stop hook asks the chat model to save what a stretch of
  conversation established, rides the same hook and is off until
  `[capture] stop_checkpoint = true`.
- **Other clients**: paste the fenced block from
  [system_prompt.md](system_prompt.md) into your `CLAUDE.md` or
  equivalent, or print it with `bettermemory init --with-addendum`.

## 5. Optional: managed deployment

The standing guard holds an agent that works through the tools: a
standing memory changes only with the user's words, checked against the
prompts the prompt hook posted (SECURITY.md, "An agent that changes the
user's rules"). An agent that runs as the user with a shell is outside
that: it can open the store file, read the key, and post a prompt of its
own to the daemon's hook endpoint with the token every hook and shim
holds. The line between the user's words and the agent's shell is the
harness's to draw, and Claude Code's sandbox draws it: command hooks and
local MCP servers run outside the sandbox with the user's full access,
while the commands the agent runs are confined. bettermemory offers no
daemon under a separate OS account. That would keep the file, the key
and the log out of the agent's reach, but the agent's account would
still hold the token the hook and the shim need, and with it the words
channel.

The settings under which the promise holds are delivered as managed
settings on macOS and Linux (the sandbox does not run on native
Windows). Generate them on the host, or on one with the same layout:

```sh
bettermemory security sandbox --format managed > managed-settings.json
```

The block goes to stdout and the notes to stderr; nothing is written.
The notes name the file to install: `/Library/Application
Support/ClaudeCode/managed-settings.json` on macOS and
`/etc/claude-code/managed-settings.json` on Linux, or a file in the
`managed-settings.d/` directory beside it. Placing it needs
administrator rights, and nothing in a user's or a project's settings
overrides it. Without `--format managed` the same block is printed for
`~/.claude/settings.json`, which the user, and an agent with a shell,
can still edit. On Linux, with the default locations, the block is:

```json
{
  "sandbox": {
    "enabled": true,
    "failIfUnavailable": true,
    "allowUnsandboxedCommands": false,
    "filesystem": {
      "denyRead": [
        "~/.claude-memory",
        "~/.config/bettermemory",
        "~/.local/state/bettermemory"
      ]
    }
  },
  "permissions": {
    "deny": [
      "Read(~/.claude-memory/**)",
      "Edit(~/.claude-memory/**)",
      "Read(~/.config/bettermemory/**)",
      "Edit(~/.config/bettermemory/**)",
      "Read(~/.local/state/bettermemory/**)",
      "Edit(~/.local/state/bettermemory/**)",
      "Read(.claude-memory/**)",
      "Edit(.claude-memory/**)"
    ]
  }
}
```

The three directories are the store directory (`bettermemory config
path` prints it; `~/.claude-memory` unless `BETTERMEMORY_DIR` or
`[storage] directory` names another), the user config directory that
holds the keys (or `BETTERMEMORY_KEYS_DIR`), and the user state
directory that holds the daemon's state file with its token (or
`BETTERMEMORY_STATE_DIR`). On Linux the last two are
`~/.config/bettermemory` and `~/.local/state/bettermemory`, as above;
on macOS both are `~/Library/Application Support/bettermemory`, and the
macOS block names that one directory in place of the two. The command
applies any `BETTERMEMORY_*` override and spells a path under the home
directory with `~/`, so one block serves every account that keeps the
default locations; on a fleet where those variables or `[storage]
directory` differ between accounts, generate it per layout. The store
directory is in the list so that memories reach the agent only through
the tools, under the caller's admission. The two `.claude-memory/**`
rules keep Claude Code's Read and Edit tools off a project's own store;
the sandbox has no entry for a path relative to the session's working
directory, so a sandboxed command can still read and write a
`./.claude-memory` there. Set `[storage] cwd_store = false` in the
managed config (below) to keep a repository from choosing the store at
all. The `denyRead` entries
hold for every process a sandboxed command starts; the
`permissions.deny` rules cover Claude Code's own Read, Edit and Write
tools, which run outside the sandbox. Beside them: no entry in
`sandbox.network.allowedDomains` that reaches the loopback (`localhost`,
`*.localhost`, any address in `127.0.0.0/8` in any spelling, `::1`,
`0.0.0.0`, `*`) without a port, or with the daemon's, since an entry
with no port opens every port on that host and the daemon listens on
`127.0.0.1`; on macOS, `sandbox.network.allowLocalBinding` left off (it
has no effect on Linux); and no `sandbox.excludedCommands`, since an
excluded command runs as the user.

Under these settings a `bettermemory` command the agent runs fails: it
can read neither the state file nor the store. The hooks and the shim
run outside the sandbox and are unaffected. What only a command does,
such as restoring a memory or answering a question about a project, is
yours to run there. Every change the agent makes goes through the tools,
and the only prompts the daemon holds as the user's words are the ones
the prompt hook posted.

What the sandbox does not cover: native Windows; a command the user
types at the `!` shell-mode prompt, which runs as the user; and MCP
clients other than Claude Code, which have no hooks, so there the words
are taken as given and the log row says so.

`bettermemory security audit` compares the settings Claude Code reads
on the host with this block and reports the gaps, beside the modes of
the store, the keys and the daemon's files. It reads the file-based
settings only (the managed file, its `managed-settings.d/` drop-ins and
the user's settings), not settings an MDM profile or a server delivers.

### The managed config

bettermemory has a managed config of its own, which pins settings the
user's `config.toml` cannot loosen, written by an administrator: the
file `/Library/Application Support/bettermemory/managed.toml` on macOS
and `/etc/bettermemory/managed.toml` on Linux, and on Windows the
registry value `ManagedConfig` under
`HKEY_LOCAL_MACHINE\SOFTWARE\Policies\bettermemory` (a REG_SZ, or a
REG_MULTI_SZ with one line per string), which Group Policy or Intune can
deploy. No environment variable moves it, and nothing under
`%ProgramData%` is read; Cygwin's and MSYS2's Python read the Linux
path and refuse it under a folder another account can write
([operations.md](operations.md#the-managed-config)). It takes `config.toml`'s sections and keys, and
every key it sets is pinned. `examples/managed.toml` is the starting
point, with the `reg add` command for Windows. It also turns telemetry
off; take that section out if you want the text of searches in the log:

```toml
[storage]
cwd_store = false

[security]
strict_provenance = true

[policy]
forbid_acknowledge = ["credential"]
```

A managed config that cannot be read or does not load stops the config
from loading, so the daemon does not start: check it with `bettermemory
config check`, which grades the user's file and the managed config and
exits 0 clean, 1 on an error and 2 on warnings only, and read what is in
force with `bettermemory config show`, which labels each setting
`default`, `user` or `managed`. A daemon reads the file when it starts:
run `bettermemory down` after a change. [operations.md](operations.md#the-managed-config)
has the rollout, and SECURITY.md what the file does and does not bind.

## 6. Coming from 8.x

[Upgrade from 8 to 9](upgrading.md) has the steps. This section says what the
import's report means, and what to do about it.

A release candidate is never what `upgrade` or `@latest` picks. Name its
version: `uv tool install bettermemory==9.0.0rcN`, or `uvx
bettermemory==9.0.0rcN migrate v8`.

8.x wrote `config.toml` with every setting spelled out, some of which
9.0 no longer reads. The migration comments out the
lines that still hold the value 8.x wrote and leaves a line you changed,
which gets a warning on each command until you delete it. A line for a setting
whose value is fixed now, like `default_max_results`, stays too: it does nothing,
and `bettermemory config check` says to delete it. `--from DIR` reads another directory and leaves
`config.toml` alone. Add `--to` with the folder of your store to bring its
memories in there: without it, a store is made in DIR itself.

What the report can say beyond its counts:

- **`skipped`**: a file 8.x left damaged, or a record the store cannot
  hold, named with its reason. Everything else came over. Mend the file
  and run the migration again, or leave it.
- **`settled`**: a memory 8.x held as active and removed at once, because
  it was stopped between the two, or one in two files. The line says which
  one counts.
- **`changed`**: on a later run, a memory a version 8 session edited,
  removed or restored after the import. Version 9 keeps its own copy and
  changes nothing: the two may both have been used since. Read the file the
  line names and make the change in version 9 if you want it. A memory
  that is `gone` was removed and pruned in 8.x and is still found here; a
  conflict that was `answered` there still waits for its answer here.
- **`journal`**: what 8.x's sessions noted for the next one with
  `episode_write`. The notes are kept, but no session opens with them and no
  search finds them. `bettermemory episodes list` prints them: have your agent
  read the last ones and save what is still open.
- **`global`**: memories you scoped `global`. That scope did nothing in
  8.x and does nothing now: a memory written in a repository belongs to
  it, and a search in another repository does not show it, as in 8.x
  between two repositories that each have a remote. One thing is new: a
  session outside any repository, or in one with no remote, saw every
  memory in 8.x, and now sees its own and the ones written outside any
  repository. The agent can still search all of them
  (`auto_scope=False`), and `bettermemory memory move ID --project
  global` lets a search anywhere find one. It leaves its repository's
  session brief then, and changes to the files it cites are no longer
  counted, so move what holds everywhere, such as how you like to work.
- **`settings`**: settings you gave a value of your own that 9.0 no longer
  uses, most of them because the value is fixed now. `bettermemory config
  check` says why for each.
- **The store is in a git repository**: 8.x's `sync` made one of it, and
  version 9 shares nothing through git. `memory.sqlite` holds every memory whole, so add
  `memory.sqlite*` to that repository's `.gitignore` before you push it
  again.
- **`no folder`**: 8.x wrote memories in a folder that is gone, and no
  repository is known to be theirs now: they name no commit, and no
  repository still in its place has their address, the one its `origin`
  names. Open a session in a repository at that address that version 9
  hasn't seen yet and it has them. If theirs, or the one the folder was a
  worktree of, is one it knows already, is still somewhere under another
  address, or has none, open a session there and ask the
  agent to merge the old project into this one: "merge project P001 into
  this one, it is the same repository". The report names the project,
  and so does `bettermemory project list`, as the one last seen at the
  old folder. `bettermemory doctor` goes on naming what is left. Merge as
  many as were that one repository. If it is gone for good, `bettermemory memory move ID --project global` keeps a
  memory you still need. A linked worktree whose repository
  was renamed is named as well: `git worktree repair` in the repository
  mends the worktree, and its memories want the merge all the same.
- **`recheck`**: memories 8.x verified against files in a repository with
  no remote. It did not keep the commit it checked them at, so each asks
  for one more check before version 9 calls it current. One whose folder is
  no repository now goes on asking: version 9 finds it, but takes a check of
  it only in the folder it was written in.

A migration that was stopped (a closed terminal, a full disk) leaves no
store behind and the 8.x files as they were: run it again. A dry run makes
the same report as the run.

If you deleted or moved a repository and put another one at the same
path, the first one's memories do not go to the second where they
recorded a remote or a commit: they stay a project of their own. The old
repository joins it again when you open it where it is now, by its
address; by a commit alone, the session asks you first. The memories are told
apart by those, and by whether the repository there now is older than
they are: one renamed since keeps its memories. A memory that recorded
neither goes with its neighbours in time. Where none of them did, as in
a repository with no remote, all of them are found in the repository at
that path now, as in 8.x.

The memories of a deleted folder go where 8.x showed them: to the
repository whose `origin` is the address theirs had, however it is
written. A fork that names it as `upstream`, or an app that names the
starter it was begun from, doesn't get them. The session there says how
many there are and how to bring them over until you answer, and in an app
that runs no hooks the first search says it. It holds nothing up.

Two cases the records cannot tell, each with its way back:

- **A repository that was renamed and cloned again.** If it holds none of
  the commits its old memories recorded, they become a second project at
  the same folder. `bettermemory project list` shows both. In the
  repository's folder, run `bettermemory project merge P002` with the old
  project's id: the two are one from then on, and every memory of both is
  found there.
- **An older repository moved to where another one was.** If it was made
  before every memory the other one left there, those memories go to it.
  Open a session once in the other repository where it is now, so that
  `bettermemory project list` shows it, and move each memory that is its
  own: `bettermemory memory move MEMORY_ID --project P002`, with that
  project's id.

The 8.x files are never written; `bettermemory export --mirror DIR`
writes the store back out as an 8.x directory whenever you want one.
[api.md](api.md#the-store) has the details.

Until the migration has run, a server pointed at the 8.x directory
refuses to start rather than open an empty store beside your memories;
its error names the directory and the command above. Client
registrations do not change: the server key, the binary and the
`instructions` block are served as before, and the plugin's hooks find
the migrated store on their own.

## 7. Optional: run the daemon as a service

The daemon starts on first use and needs no service. To have it
supervised, started at login and again after a crash:

```sh
bettermemory service install     # a LaunchAgent on macOS, a systemd user unit on Linux
bettermemory service status      # installed, current, loaded, and the daemon's state
bettermemory service uninstall
```

`service print` shows the unit without writing it. Run `install` as the
user, never under `sudo`, from the install the clients run: it refuses
an interpreter in a package manager's cache, which rules out the
plugin's `uvx` launcher, so install the tool first (section 1). Other
platforms get the command to supervise yourself and exit 2.
[operations.md](operations.md#running-it-as-a-service) has what the unit
pins and the caveats.

## 8. Optional: shell completion

`bettermemory completion bash|zsh|fish` prints a completion script
generated from the installed version's own parser; regenerate it after
an upgrade.

```sh
eval "$(bettermemory completion bash)"     # in ~/.bashrc
eval "$(bettermemory completion zsh)"      # in ~/.zshrc, after compinit
bettermemory completion fish > ~/.config/fish/completions/bettermemory.fish
```

## Uninstall

With the Claude Code plugin, follow [its own steps](../plugin/README.md#uninstall).

**1. Close your apps, then stop the background process.** An open session starts
it again. Note the folders that the second command prints: you may need them in
step 4.

```sh
bettermemory service uninstall     # only if you ran `service install`
bettermemory config path
bettermemory down
```

Run `down` inside each project with its own `.claude-memory` folder too.

**2. Take bettermemory out of your apps.**

- Delete the `bettermemory` entry from each app's config file. [clients.md](clients.md)
  says where the files are.
- Claude Code: `claude mcp remove bettermemory -s user`. If you copied the hooks,
  delete each one that names `bettermemory` under `"hooks"` in
  `~/.claude/settings.json`. They run through `uvx`, so without the package they
  go on running, and start the background process again.
- If you pasted the long-form policy into a `CLAUDE.md`, delete it there. If you
  set up [shell completion](#8-optional-shell-completion), take it out too, or every new
  shell says that `bettermemory` isn't found.

**3. Remove the package,** the way you installed it:

```sh
uv tool uninstall bettermemory     # or: pipx uninstall bettermemory, pip uninstall bettermemory
```

**4. Your memories are still there.** Leave them if you may come back. To delete
them for good, delete the `store` folder that step 1 printed, a project's own
`.claude-memory` folder, and the folders of the `config file` and the `state`. Do
this only after `down`: a process that is still running saves its store back.

Two small files stay in your projects: `.git/info/bettermemory` in each
repository, and a `bettermemory.toml` where you ran `bettermemory project init`.
Both are safe to delete, and so are the empty `*.bettermemory.lock` files beside
your apps' config files.

## Troubleshooting

Start with `bettermemory doctor`: each check it fails or warns on names
its fix.

- **`bettermemory` not found** when the client starts the server: use
  the absolute path (`bettermemory init --client X` does this).
- **Memories not found by `memory_search`**: `bettermemory config path`
  prints the store directory and the rule that chose it
  (`BETTERMEMORY_DIR`, `[storage] directory`, a project's
  `./.claude-memory/`, or the default `~/.claude-memory/`). A project-scoped
  `./.claude-memory/` overrides the global one unless `[storage]
  cwd_store = false`.
- **The daemon does not start after a config change**: the config does
  not load. `bettermemory config check` names the file and the line.
- **No memory tools in any app, and `up` says `attempt to write a readonly
  database` or `unable to open database file`**: your account can't write the store's folder, after a restore
  from an archive, a `sudo` or a volume mounted read-only. `bettermemory
  doctor` names the folder; make it and its files yours and writable
  (`0700` and `0600`). The memories in it are whole.
- **The server refuses to start, naming `bettermemory migrate v8`**: the
  store directory holds an 8.x store (memory files, event shards or a
  tombstone directory) and no `memory.sqlite`, or one whose import did not
  finish. Run the migration ([steps](upgrading.md)), again if it was stopped; the 8.x
  files are left as they are.
- **`invalid choice: 'v8'`**: the bettermemory that ran is an 8.x one.
  Update it first ([Upgrade from 8 to 9](upgrading.md)).
- **The daemon's log says the store was opened without its key**: this
  machine did not hold the store's key, which lives under the user
  config directory (`keys/<store_id>.key`, or under
  `BETTERMEMORY_KEYS_DIR` when that is set), never in the store. The
  server wrote a new key and appended a `rekey` row. Rows signed under
  the old key keep the labels they arrived with, because their
  pointers cannot be checked here (under `[security] strict_provenance
  = true` they read `unaccounted` instead), and `bettermemory log
  verify` reports the store `unverifiable`. If the old key turns up,
  `bettermemory key import FILE` files it back as a retired key, on the
  record (FILE is a `bettermemory key export` or the key file itself).
- **The daemon does not start, and its log says the key file "is there
  and cannot be read"**: the key file, or a symbolic link to it or to
  the keys directory, cannot be read (a permission, a volume not
  mounted). Nothing is rekeyed over it; every writing open fails until
  the file can be read again, owner-only (`0600`).
- **A store "opens for reading only" because "the key ring ... belongs
  to the store at" another path**: two store files carry one store id (a
  copy of the store in another directory, say), and the key ring is
  bound to the other one, whose key, head and anchor it keeps. Searches
  go on and nothing is saved: the session brief says so in its first
  line, and a call that would write answers with the reason. Move or
  remove one of the two, or run `bettermemory key adopt --yes` with
  `BETTERMEMORY_DIR` naming the directory of the file to keep, which
  binds the key ring to it on the record; the other then opens for
  reading only. [operations.md](operations.md#files-and-modes) has the
  binding.
- **A store "opens for reading only" because the key ring "is bound to
  no store file yet and holds a history this file does not carry"**: a
  key ring from before 9.0.0rc13 is bound only to the file that carries
  its history; the message names it by the anchor's and the head's
  seqs, and `bettermemory key show` in a store's directory says whether
  it is that file. Open that store first, which binds the ring to it, or
  run `bettermemory key adopt --yes` from its directory, which binds it
  on the record and refuses a file that does not carry the history.
  `bettermemory log accept-history --yes` is only for a store whose
  history was replaced on purpose and that no other file with its id
  carries: run on a stale copy, it hands that copy the ring.
- **`bettermemory log verify` reports `tampered`**: a log row fails its
  MAC, the chain is broken, or a table holds a row no log row produced.
  `--json` names the rows. Nothing repairs a tampered store in place;
  the rows it names are the ones to look at.
- **`log verify` reports `foreign_segment`**: rows signed under a key
  this machine does not hold come after its own history. Either
  something wrote into the store file without the key, or the store was
  moved away and back, or opened once under another
  `BETTERMEMORY_KEYS_DIR`; in those two cases, `bettermemory key import`
  of the other key (a `key export` of the keys directory that holds it)
  files it as a retired key and restores `ok`
  ([operations.md](operations.md#monitoring)).
- **`log verify` reports `origin_mismatch`**: the row where this
  machine's history of the store begins is gone or changed. A store file
  copied over the existing one from another machine reads this too; the
  recovery is in [operations.md](operations.md#monitoring).
- **Model over-calling `memory_search`**: verify the client surfaces
  the server's `instructions` block; if not, paste
  [system_prompt.md](system_prompt.md) into `CLAUDE.md`.
