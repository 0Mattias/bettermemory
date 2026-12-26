# Share your memories between computers

Your computers can hold the same memories. They talk to each other over `ssh`,
with nothing in between: no account, no server of ours, no cloud folder. Each one
has a secret key of its own, which never leaves it.

## Does it work on mine?

| Computer | |
|---|---|
| Mac, with Apple silicon or an Intel chip | yes, macOS 11 or later |
| Windows, on x86-64 or ARM | yes, see [On Windows](#on-windows) |
| Linux, on x86-64 or ARM, Alpine too | yes |
| 32-bit systems, and others | no |

Where it doesn't work, everything else in bettermemory does.

## Before you pair

- **Pairing is one way.** Once a store is paired, no version before 9.0.0 can open
  it again, not even after you take the computer off the list. Both screens say so
  before you answer. Run `bettermemory backup create` first if you want a way back.
- **Install the same version of bettermemory on both,** with
  `uv tool install bettermemory`. The Claude Code plugin alone doesn't add the
  command. If both had the same memories in version 8, [import](upgrading.md) them on
  one computer only.
- **Each needs a store.** `bettermemory project list` makes one if there is none.
  Then `bettermemory device list` should say `This device is not paired with another.`
  If it doesn't know the word `device`, that install has no sync.
- **The first computer has to reach the new one with `ssh`,** without a password.
  Run `ssh desk.local` once, with the new one's name, and accept its key. Then
  `ssh -o BatchMode=yes desk.local exit` should print nothing. The new one has to let
  `ssh` in: on a Mac, turn on Remote Login in System Settings, under General,
  Sharing. On Linux, an `ssh` server has to run. For Windows, see
  [On Windows](#on-windows).

## Pair two computers

On the new one, at its own keyboard or in an `ssh` session:

```sh
bettermemory device join
```

It waits. On the first one:

```sh
bettermemory device add desk desk.local
```

`desk` is what you want to call the new one: `a-z`, `0-9` and `-`. `desk.local` is
what you'd give `ssh`. Both screens then show six words. If they're the same, type
`yes` on both. If not, type `no`.

The first one now keeps the list of your devices. Only it can add or remove one, so
add a third computer from there too.

On that list the first one is called by its host name. If both computers have the
same host name, give it another in this first `add`:

```sh
bettermemory device add desk desk.local --as laptop
```

If `add` says it found no bettermemory on the other device, `device join` there
shows a line for `~/.ssh/authorized_keys` that says where it is.

## Sync

```sh
bettermemory sync now desk.local
```

One run brings both up to date. Either computer can start it, if it can reach the
other with `ssh`. If it breaks off, run it again: it goes on from there.

**Nothing syncs by itself in 9.0.** Run this when you switch computers, or have
`cron`, `launchd` or the Task Scheduler of Windows run it, with the full path that
`which bettermemory` shows (`where.exe bettermemory` on Windows). A scheduled run asks nothing, and what needs your yes waits.

`bettermemory device list` shows when each device last synced, what waits and why the
last try failed. `bettermemory doctor` says so too.

## What happens to a memory

- **New or edited on one:** the other gets it. A text that looks like it holds a
  secret is not taken, and `sync now` says so.
- **Filed on both since the last sync**, under another scope or with a link: it gets
  what both did. That never brings old words or a removed memory back.
- **Edited on both since the last sync:** one text stands, the same one on every
  device. A fixed rule picks it, not the clock, so it may be the older edit. The
  other text is kept as a memory of its own, and the pair is listed for you. If the
  memory had been replaced before, neither text counts as current, and the pair is
  not listed.
- **No longer true, or true again:** when you remove what replaced a fact, the old
  fact counts as current on no device. When you say on one that it holds after all,
  it holds on all of them. What you said last stands.
- **Removed so that it can be restored:** it is removed on the other too. If the
  other edited it since the last sync, the edit stands.
- **Used:** a memory that nobody uses stops coming up by itself after a while. When
  your agent used it on one device, it stays in use on the others too. They learn
  the day of the last use, and nothing else about it.
- **Moved to another project, or made to hold in every project:** it is so on the
  others too. What you said last stands.
- **Forgotten:** it goes everywhere, for good. No edit on another device saves it.

## When both changed the same memory

```sh
bettermemory review conflicts
```

This lists each pair with both ids. If one text is wrong, forget it:
`bettermemory sync forget ID`. That reaches your other devices. If it says the other
side would go too, keep both, or save the text you want as a new memory and then
forget both ids in one command.

If both are right, take the pair off the list:

```sh
bettermemory review conflicts --resolve ID --verdict compatible
```

Here `ID` is the pair's, which starts with `cf-`. Your other devices have the answer
after the next sync, as long as neither text changed since. Up to 100 answers go
with one memory.

## Forgetting

`bettermemory sync forget ID` forgets a memory, and so does your agent when you ask
it to. Your other devices forget it when they next sync.

**Backups and exports you made earlier still hold the text.** Forgetting reaches the
stores of your paired devices, not those files. Delete them yourself.

A mistake on one device shouldn't empty the others. So other devices can have one
forget at most 20 memories a day without your yes. If a sync would go past that,
the forgets wait, and `sync now` lists them and asks. The limit is for forgetting
only. What was removed and can be restored isn't counted:
`bettermemory tombstones restore ID` brings it back. Forgetting old removals with
`bettermemory tombstones prune` never takes a memory that still stands on another
device without your yes there.

Before you answer, you can read a memory that waits, on the device that still has it:

```sh
bettermemory memory history ID --diff
```

Your yes on the device that keeps the list counts for the one it's syncing with too.
On any other device it counts for that device alone. So run `sync now` on the one
that keeps the list, once for each of the others. To keep a text that waits, write it
as a new memory before you say yes.

Where nobody can answer, as in a script, `bettermemory sync now desk.local --yes` shows
the same list and says yes to it. It covers what that one sync lists. What is forgotten
later waits again. Run `bettermemory backup create` before it.

## Projects and forks

A memory goes to the same repository on the other computer, whatever the folder is
called. bettermemory knows a repository by its commits and remotes. Where it can't
tell, it asks and doesn't guess:

```sh
bettermemory project pending
```

Each question comes with the commands that answer it. Answer on each device.

**A fork** shares its commits with the original, so it can land in the same project.
To keep it apart:

1. On the first computer, in the fork's folder, run `bettermemory project new`. Then
   sync.
2. On the other one, run `bettermemory project list`. If its clone of the fork is
   listed under the original, run `bettermemory project new` in that clone.
3. There, run `bettermemory project join ID`, with the id of the fork's project that
   came by sync. `project list` marks it `provisional: import`.

**What you do to a project travels too:** making two projects one with
`bettermemory project merge`, and undoing that with `project unjoin`. Say it on one
device and sync. If you said two different things, the later one stands.

- `project new` makes a clone a project of its own on the computer it is on, and the
  memories written in it go along on every device. The other computers' clones stay
  where they are. Follow the steps above to move them.
- Project ids like `P001` differ between computers, so look them up with
  `project list`.

## On a Mac: "Local Network"

From Terminal, or over `ssh`, macOS asks nothing. When an app or a background job
runs the sync, macOS asks once whether it may find devices on your local network.
Say yes, or the sync won't reach a computer in your own home or office. You can change it
later in System Settings, under Privacy & Security, Local Network.

## On Windows

A computer with Windows can call the others as it is: `ssh` comes with Windows. For
the others to reach it, turn on its `ssh` server, once:

1. In Settings, under System, Optional features, add **OpenSSH Server**.
2. In the Services app, start **OpenSSH SSH Server** (`sshd`) and set its startup type
   to Automatic.
3. The network has to be a private one in Settings, or the firewall may keep the others
   out.

To let another computer in without a password, its public key goes into
`.ssh\authorized_keys` in your user folder. **If your account is an administrator's,
Windows doesn't read that file.** The key goes into
`C:\ProgramData\ssh\administrators_authorized_keys` instead, which only
administrators and the system may have access to.

Install bettermemory there with the whole version of Python, not at `ssh` but at its own
keyboard:

```sh
uv tool install --python 3.13.14 bettermemory
uv tool update-shell
```

The `ssh` server of Windows 11 starts no program through a link that a user made. Without
a whole version uv can put such a link before its Python, and then the other computers
can't start bettermemory there. `device join` and `device add` tell you if that is so.

The rest is as above, in a terminal: PowerShell, the Command Prompt or Git Bash. The
`ssh` server may start any of them.

- **If `add` says it found no bettermemory on the Windows computer,** its `ssh` server
  doesn't know the folder of the command yet. Run `uv tool update-shell` there and try
  again. Or use the line that `device join` shows.
- That line works in the Command Prompt's shell, which the server uses unless you
  changed it. If you made PowerShell its shell and the path has a space in it, put a
  `&` and a space before the path.

## Take a computer off, or pair it again

On the device that keeps the list:

```sh
bettermemory device remove desk
```

`desk` keeps the memories it has, and gets no new ones.

To bring back a computer that is or was on a list:

1. On that computer: `bettermemory device reset`. Its memories stay.
2. On the one that keeps the list: `bettermemory device remove desk`, if `desk` is
   still there. A reset doesn't take the old name off the list.
3. Pair it again, as above. It may ask whether you trust the memories from before the
   reset. Without your yes they stay on that computer.

If the computer that keeps the list is lost, run `device reset` on each of the
others. Then pair them again from the one that is to keep the new list.
