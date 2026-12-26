# Plugins for Bastion

The bucket [Bastion](https://github.com/ZexCloud/bastion) offers under **F7**, then `n`. One repository,
many plugins, like the buckets of Scoop.

| | | kind |
|---|---|---|
| **Minecraft** (`pumpkin`) | a Minecraft server in a minute, with [Pumpkin](https://pumpkinmc.org) | native |
| **Services** (`services`) | what systemd runs: what failed, logs, start and stop | sandboxed |
| **Pulse** (`pulse`) | live graphs of the processor and the network | native |

From the shell: `bastion plugin add pumpkin`.

## Minecraft

Answer a few questions, and Bastion fetches Pumpkin's own release (checksum checked), starts it, keeps it
running and opens its port on your router. The section shows who plays and the console.

* `a` lets someone in, `o` gives or takes the right to use every command, `k` kicks, `b` bans or pardons,
  `d` takes someone off the list, `c` writes to the chat; with `/` in front it is a command.
* `s` starts and stops (the world is saved), `r` restarts, `e` holds the settings.
* `u` updates Pumpkin. The world is copied to `world-before-update` first.
* By default only people you add may join. Pumpkin's statistics are off unless you switch them on.
* Pumpkin's builds need a very new C library (glibc 2.43; Debian 13 has 2.41). Where the system's is too old,
  the plugin fetches Debian's newer one into its own folder, for Pumpkin alone. The system is not changed.
* Everything else is in `plugins/pumpkin/data/pumpkin.toml` in Bastion's folder; the plugin only changes what
  its forms show.

Pumpkin is still being worked on, so some things of the original game are missing. It is a program of its own
under the GPL-3.0, made by [Pumpkin-MC](https://github.com/Pumpkin-MC/Pumpkin); this plugin only runs it.
Not an official Minecraft product, and not approved by or associated with Mojang or Microsoft.

## Adding a plugin

Put it in `plugins/NAME`, written as described in
[Bastion's guide](https://github.com/ZexCloud/bastion/blob/main/docs/plugins.md), and open a pull request.
A sandboxed one asks for less trust, so prefer that when it is enough.

`bucket.json` is the list Bastion reads. `scripts/publish.sh NAME...` builds the named plugins, uploads them to
the release `files` and renews the list. Raise the version in the plugin's manifest first: published files are
never replaced.

To keep a bucket of your own, copy this layout or just write a `bucket.json`:
`bastion plugin bucket make --help`.
