# Share your memories between computers

Your computers can hold the same memories. They talk to each other over `ssh`,
with nothing in between: no account, no server of ours, no cloud folder.

## Does it work on mine?

| Computer | In 9.0 |
|---|---|
| Mac with Apple silicon | yes |
| Linux on x86-64 (Ubuntu, Debian, Fedora and most others) | yes |
| Windows | planned for 9.1 |
| Mac with an Intel chip, Linux on ARM, Alpine | not yet |

Where it doesn't work, everything else in bettermemory does.

## Before you pair

- **Pairing is one way.** Once a store is paired, no version before 9.0.0 can open
  it again, not even after you take the computer off the list. Both screens say so
  before you answer. `bettermemory backup create` first, if you want a way back.
- **bettermemory has to be installed as a command on both,** with
  `uv tool install bettermemory`. The Claude Code plugin alone doesn't add one.
- **`ssh` has to get from one to the other without asking for a password.** Try
  `ssh NAME true`: it should end without a word. A sync finds bettermemory by itself
  where `uv`, `pipx` and Homebrew put it. If it's somewhere else, `device join` shows
  the line that tells `ssh` where.

## Pair two computers

On the new one:

```sh
bettermemory device join
```

It waits, and says what to run on the first one:

```sh
bettermemory device add desk desk.local
```

`desk` is what you want to call it, and `desk.local` is what you'd give `ssh`. Both
screens then show six words. If they're the same, type `yes` on both.

## Sync

```sh
bettermemory sync now desk.local
```

**Nothing syncs by itself in 9.0.** Run this when you switch computers, or have
`cron` or `launchd` run it. One run brings both up to date, whichever of the two
starts it.

If you changed the same memory on both, one version stands and the other is kept as
a copy. Nothing is lost.

Forgetting reaches the other computer too: the text is erased there at its next
sync. More than 20 forgotten memories a day from another computer wait, and
`sync now` asks you before they go, so a mistake there can't empty this one.

`bettermemory device list` says when each computer last synced, what waits for your
yes and why the last try failed. `bettermemory doctor` warns about it too.

## On a Mac: "Local Network"

From Terminal, or over `ssh`, macOS asks nothing. When an app or a background job
runs the sync, macOS asks once whether it may find devices on your local network.
Say yes, or the sync won't reach a computer in your own home or office. You can change it
later in System Settings, under Privacy & Security, Local Network.

## Take a computer off

```sh
bettermemory device list
bettermemory device remove desk
```

It keeps the memories it has, and gets no new ones.
