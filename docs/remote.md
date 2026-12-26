# One memory for every Claude app

`bettermemory remote` serves a store of yours to Claude on the web, the phone
and other accounts, as a custom connector. It has one owner. There is no
sign-up, no password and no page that shows memories: an agent on your own
computer makes a code, you type it into the page the app opens, and that app is
connected.

It needs Linux or macOS, a computer that stays on, and a public `https://`
address that leads to it. Claude's servers call that address, so one that only
works at home does not do.

## Two processes

| | holds the store | reached by |
|---|---|---|
| `bettermemory remote serve` | yes | a socket in the file system |
| `bettermemory remote door --url https://NAME` | no | the internet |

The door answers the network and asks the service, which checks the token of
every call itself. Run them as two users. Whoever takes over the door then has
what passes through it, and neither the store nor its key.

```ini
# /etc/systemd/system/bettermemory-remote.service
[Unit]
Description=bettermemory for Claude's apps: the store's side
[Service]
User=YOU
Group=bettermemory-remote
RuntimeDirectory=bettermemory-remote
RuntimeDirectoryMode=0750
UMask=0077
ExecStart=/opt/bettermemory/bin/bettermemory remote serve --socket /run/bettermemory-remote/socket
Restart=on-failure
NoNewPrivileges=yes
[Install]
WantedBy=multi-user.target
```

```ini
# /etc/systemd/system/bettermemory-door.service
[Unit]
Description=bettermemory for Claude's apps: the internet's side
Wants=bettermemory-remote.service
After=bettermemory-remote.service
[Service]
DynamicUser=yes
SupplementaryGroups=bettermemory-remote
ExecStart=/opt/bettermemory/bin/bettermemory remote door --url https://NAME --socket /run/bettermemory-remote/socket
Restart=on-failure
ProtectHome=yes
ProtectSystem=strict
ProtectProc=invisible
PrivateDevices=yes
PrivateTmp=yes
NoNewPrivileges=yes
CapabilityBoundingSet=
RestrictAddressFamilies=AF_UNIX AF_INET
IPAddressDeny=any
IPAddressAllow=127.0.0.1
InaccessiblePaths=-/run/dbus -/run/systemd/resolve -/run/tailscale -/run/avahi-daemon -/run/user
MemoryMax=512M
TasksMax=64
[Install]
WantedBy=multi-user.target
```

With these lines the door reaches this computer and nothing else, neither your
home network nor a name server. Make the group with
`groupadd --system bettermemory-remote`. The program lies
outside your home directory, since the door may not look into it.

## The address

The door listens on `127.0.0.1:8791`. Any tunnel or proxy that ends TLS on this
computer and passes the host's name on will do. [Tailscale
Funnel](https://tailscale.com/docs/features/tailscale-funnel) needs no domain
and no open port, and its relays do not decrypt:

```sh
tailscale funnel --bg 8791
```

A tunnel that ends TLS at the company that runs it lets that company read what
passes.

## Connecting an app

1. On the computer that holds the store: `bettermemory remote connect personal
   --every-project` prints a code. With `--project NAME` instead it reaches those
   projects and the ones it makes itself; with neither, only its own.
2. In Claude: Settings, Connectors, Add custom connector, with
   `https://NAME/mcp`. On a Team plan an owner adds it and each member connects.
3. Press Connect and type the code.

One code connects one app, once, within an hour. Give every account a name of
its own.

## What a connection may do

- **Read** the projects it was given, and 300 different memories a day
  (`--reads`). Past that it reads nothing until the next day.
- **Write** 300 times a day. What it saves says which connection it came
  through. Other connections see it as the user's words. On your own computers it
  waits like anything from outside, and becomes a rule there only after
  `bettermemory outside confirm ID`.
- **Change and remove** only what came through a connection. What your own
  computers saved is changed there.
- **Remove** at once from every session; the text is erased three days later.
  Until then `bettermemory tombstones restore ID` brings it back.

A connection ends after 30 days without use and after a year in any case. A
token that was replaced and comes back, or a sign-in used twice, ends it at once,
and the next session on another connection says so.

| | |
|---|---|
| `bettermemory remote list` | the connections and when each was last used |
| `bettermemory remote disconnect NAME` | ends one, at its next call |
| `bettermemory remote close` | ends all |
| `bettermemory remote undo NAME` | lists what one saved, changed and removed; `--yes` takes it back |

## Backups

`bettermemory backup create` holds the memories and not the connections. After a
restore each app connects again with a new code.
