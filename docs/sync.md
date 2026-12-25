# Sync between your own devices

Two or more of your own computers can hold the same memories. They talk to
each other over SSH, when you say so. No server and no account is involved,
and the key that a device signs with never leaves it.

You need bettermemory 9 on each device, on macOS or Linux, installed with
`uv tool install`, `pipx` or `pip` (not run through `uvx`), and SSH access
from one to the other: `ssh hub.local` has to work without a password and
with a host key you have accepted before.

> **No going back:** a store that was paired cannot be opened by an earlier
> version of bettermemory any more, also not after `device reset`. Make a
> backup first with `bettermemory backup create`.

## Pair two devices

1. On the new device, at its own keyboard: `bettermemory device join`. It
   waits.
2. On the device you want to manage the others from:
   `bettermemory device add hub hub.local`. `hub` is the name you give the new
   device, and `hub.local` is what you would give `ssh`.
3. Both screens show the same six words. Compare them, and say yes on both. If
   they differ, somebody is in between: say no.

The device that added the first one keeps the list. Only it can add or remove
others, so pair each further device from there.

## Sync

```
bettermemory sync now hub.local
```

Either device can call the other. It says what came, what went, what was
refused and why, and what waits for your yes. A sync that breaks off loses
nothing: the next one goes on from there. Nothing syncs by itself, so put the
line in `cron` or `launchd` if you want that. There it asks nothing, and what
needs your yes waits.

`bettermemory device list` shows when each device last synced, what waits and
why the last try failed. `bettermemory doctor` says so too.

## What happens to your memories

- **Edited on two devices:** the later edit stands, and the other is kept
  beside it and shown as a conflict. No text is lost.
- **Removed or restored:** what was done last stands everywhere.
- **Forgotten:** `bettermemory sync forget ID` forgets for good, and so does
  `memory_remove` with a forget. Every other device forgets it at its next
  sync, and none can bring it back.
- **Many at once:** other devices can take no more than 20 memories a day from
  one without your yes there. At a terminal `sync now` shows them and asks.
- **Old removals:** `bettermemory tombstones prune` and `bettermemory sync
  prune --older-than 30` take only what every device has heard of. A memory
  that stands on another device stays there until you say yes.
- **Projects:** a memory goes to the same repository on the other device,
  known by its commits and remotes. Where a clone can be either of two, such
  as a fork and its original, it goes to a project of its own and you are
  asked. `bettermemory project` answers.
- **What looks like a secret** is not taken by the other device, and both say
  so.

## Remove, reset, lose a device

- `bettermemory device remove NAME` takes a device off the list for good. It
  keeps the memories it has and gets no new ones.
- `bettermemory device reset` takes the device you are on off every list, to
  pair it anew. Its memories stay, and what it forgot stays forgotten.
- If the device that keeps the list is lost, run `device reset` on another,
  and then on each of the rest, and pair them again from there.

## Let a key do this and nothing else

SSH access for a sync need not be access to the machine. `device join` prints
the start of a line for `~/.ssh/authorized_keys` on the device that is called.
Put it in front of the key that calls:

```
restrict,command="/home/me/.local/bin/bettermemory sync answer" ssh-ed25519 AAAA...
```

## When it does not work

| It says | Do |
| --- | --- |
| no program on the other device | Install it there with `uv tool install`. SSH starts no login shell: it looks on its own `PATH`, in `~/.local/bin` and in Homebrew's folders. Elsewhere, use the line above with the whole path. |
| the host key is not known | Run `ssh hub.local` once and check the key. |
| not paired, or removed from the list | Pair it again from the device that keeps the list. |
| the store is in use | Another command holds it. Try again. |
