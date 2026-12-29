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

Choose the version, answer a few questions, and the plugin fetches Pumpkin's own release (checksum checked),
starts it, keeps it running and opens its port on your router.

**The version.** First choose *stable* or *nightly*. For stable, a list shows every release there is, and which
Minecraft (Java) your players need for each:

| Pumpkin | who can join |
|---|---|
| for Minecraft 26.4.1 (0.3.1) | only 26.4.1; with the translator below, 1.7.2 to 26.4.1 |
| 0.3.0, 0.2.2, 0.2.1, 0.2.0 | only the one version in the list |
| 0.1.0-dev, the first one | 1.7.2 to 26.2 |

`u` changes the version later or updates. The world is copied to `world-before-update` first. An older Minecraft
cannot open a newer world: when you go back to one, your world is put aside as `world-of-26.4.1`, and a new one
starts. 0.2.1 has a mistake that makes it hang when it stops; the plugin has it save the world before.

**The translator** is [pumpkin-java-multiversion](https://github.com/Pumpkin-MC/pumpkin-java-multiversion), made
by Pumpkin's own makers (GPL-3.0). Where there is one for the version you choose, it is set up along with it, and
`v` adds it to a server you already have. It is in the list of the server's plugins as "Older Minecraft versions",
so `space` switches it off. It needs about 50 MB of memory.

**The screen** shows how long it runs, who plays, processor, memory, speed (ticks per second), the size of the
world, the people, the server's plugins and the console. If the server ends by itself, it says why and Bastion
starts it again.

* **People:** `a` lets someone in, `o` gives or takes the right to use every command, `k` kicks, `b` bans or
  pardons, `d` takes someone off the list. By default only people you add may join.
* **The server's plugins** (`→` goes to the list): `p` shows what
  [Pumpkin's marketplace](https://market.pumpkinmc.org) has, `f` searches, `Enter` gets one. `space` switches
  one off and on, `d` removes it, `n` updates them all. When one wants permissions, `Enter` shows which, and you
  decide about each. This uses `ppm`, Pumpkin's package manager, which stays in the plugin's own folder.
  The server restarts for changes; when somebody is playing, it waits for your `r`.
* `c` writes to the chat; with `/` in front it is a command. `s` starts and stops (the world is saved), `r`
  restarts, `e` holds the settings. Pumpkin's statistics are off unless you switch them on.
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
