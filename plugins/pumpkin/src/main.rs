//! A Minecraft server in a section of Bastion. The server is Pumpkin (https://pumpkinmc.org), written
//! in Rust, and so is this: it fetches Pumpkin's own release, writes its settings, keeps it running
//! and shows who plays. Pumpkin itself is a program of its own (GPL-3.0), not part of this plugin.

mod fetch;
mod lib_c;
mod server;

use bastion_plugin::*;
use fetch::Fetching;
use server::{Person, Setup, Status};
use std::path::{Path, PathBuf};

const SERVICE: &str = "server";
/// In the plugin's folder. `cache` is not in the backups: it can be fetched again.
const PROGRAM: &str = "./cache/pumpkin";
/// A script that starts it, see `lib_c`.
const START: &str = "./cache/start";
const MODES: [&str; 3] = ["Survival", "Creative", "Adventure"];
const LEVELS: [&str; 4] = ["Peaceful", "Easy", "Normal", "Hard"];
const LISTED: &str = "people I add";
const EVERYONE: &str = "everyone";

#[derive(Default)]
struct Pumpkin {
    data: PathBuf,
    domain: String,
    setup: Option<Setup>,
    fetching: Option<Fetching>,
    /// what to tell the server once it answers
    queue: Vec<String>,
    pid: Option<u32>,
    status: Option<Status>,
    people: Vec<Person>,
    console: Vec<String>,
    /// a newer release that was found
    newer: Option<fetch::Release>,
    ticks: u32,
    home: String,
}

fn field(key: &str, label: &str, hint: &str, value: impl Into<String>) -> Field {
    Field {
        key: key.into(),
        label: label.into(),
        hint: hint.into(),
        default: value.into(),
        ..Default::default()
    }
}
fn choice(key: &str, label: &str, hint: &str, of: &[&str], value: &str) -> Field {
    Field {
        kind: Kind::Choice,
        choices: of.iter().map(|s| s.to_string()).collect(),
        ..field(key, label, hint, value)
    }
}
fn toggle(key: &str, label: &str, hint: &str, on: bool) -> Field {
    Field {
        kind: Kind::Toggle,
        ..field(key, label, hint, if on { "yes" } else { "no" })
    }
}

fn tell<T>(r: Result<T, String>) -> Option<T> {
    r.map_err(|e| host::notify(false, e)).ok()
}

/// This machine's address at home. Nothing is sent.
fn home_address() -> String {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").and_then(|_| s.local_addr()))
        .map(|a| a.ip().to_string())
        .unwrap_or_default()
}

fn free_port(from: u16) -> Option<u16> {
    (from..from + 200).find(|p| std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok())
}

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let t = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy(&e.path(), &t)?;
        } else {
            std::fs::copy(e.path(), t)?;
        }
    }
    Ok(())
}

impl Pumpkin {
    fn program(&self) -> PathBuf {
        self.data.join(PROGRAM)
    }

    fn keep(&self) {
        host::save("setup", &self.setup);
        host::save("queue", &self.queue);
    }

    fn send(&mut self, command: &str) -> bool {
        tell(host::input(SERVICE, command)).is_some()
    }

    fn look(&mut self) {
        self.pid = host::running(SERVICE);
        let Some(s) = &self.setup else { return };
        self.status = self
            .pid
            .and_then(|_| server::status(s.ask_port, &s.secret).ok());
        if self.status.is_some() && !self.queue.is_empty() {
            for c in std::mem::take(&mut self.queue) {
                self.send(&c);
            }
            host::save("queue", &self.queue);
        }
        let online = self.status.as_ref().map_or(&[][..], |s| &s.players);
        self.people = server::people(&self.data, online);
        self.console = host::printed(SERVICE, 300);
    }

    /// Write the settings, start the server, open its ports.
    fn launch(&mut self) -> Result<(), String> {
        let Some(s) = self.setup.clone() else {
            return Ok(());
        };
        let file = self.data.join("pumpkin.toml");
        let old = match std::fs::read_to_string(&file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("pumpkin.toml: {e}")),
        };
        let v6 = std::fs::read_to_string("/proc/net/if_inet6").is_ok_and(|t| !t.is_empty());
        let new = server::configure(&old, &s, v6)?;
        // through a second file, and only for our eyes: there is a secret in it
        let tmp = file.with_extension("new");
        let write = || -> std::io::Result<()> {
            use std::{io::Write, os::unix::fs::OpenOptionsExt};
            let _ = std::fs::remove_file(&tmp);
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?
                .write_all(new.as_bytes())?;
            std::fs::rename(&tmp, &file)
        };
        write().map_err(|e| format!("pumpkin.toml: {e}"))?;
        let start = self.data.join(START);
        std::fs::write(&start, lib_c::script(&self.data))
            .and_then(|_| {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&start, std::fs::Permissions::from_mode(0o755))
            })
            .map_err(|e| format!("{START}: {e}"))?;
        host::console_service(SERVICE, START, &[], &[])?;
        self.doors(&s)
    }

    /// The ports the router should let through.
    fn doors(&mut self, s: &Setup) -> Result<(), String> {
        if s.internet {
            self.domain = host::open("java", s.port, false)?;
        } else {
            host::close("java")?;
        }
        if s.internet && s.bedrock {
            host::open("bedrock", server::BEDROCK, true)?;
            host::open("bedrock-signal", server::BEDROCK, false)?;
        } else {
            host::close("bedrock")?;
            host::close("bedrock-signal")?;
        }
        Ok(())
    }

    fn stop(&mut self) -> Result<(), String> {
        host::stop_service(SERVICE)?;
        self.pid = None;
        self.status = None;
        Ok(())
    }

    fn restart(&mut self) {
        let r = self.stop().and_then(|_| self.launch());
        tell(r);
        self.look();
    }

    fn fetch(&mut self) {
        let Some(r) = tell(fetch::latest()) else {
            return;
        };
        self.begin(r);
    }

    fn begin(&mut self, r: fetch::Release) {
        // next to the one in use, which is replaced when this one is complete
        let to = self.data.join("cache/pumpkin.new");
        self.fetching = tell(Fetching::begin(r, &to));
    }

    fn fetched(&mut self, version: String) -> Result<(), String> {
        let old = self
            .setup
            .as_ref()
            .map(|s| s.version.clone())
            .unwrap_or_default();
        let had = self.program().is_file();
        self.stop()?;
        let world = self.data.join("world");
        if had && world.is_dir() {
            // a newer Pumpkin may change how worlds are kept
            let aside = self.data.join("world-before-update");
            let _ = std::fs::remove_dir_all(&aside);
            if let Err(e) = copy(&world, &aside) {
                let _ = self.launch();
                return Err(format!("not updated: the world could not be copied: {e}"));
            }
        }
        std::fs::rename(self.data.join("cache/pumpkin.new"), self.program())
            .map_err(|e| e.to_string())?;
        if let Some(s) = &mut self.setup {
            s.version = version.clone();
        }
        self.newer = None;
        self.keep();
        self.launch()?;
        host::notify(
            true,
            if had && old != version {
                format!("updated to {version}; the world as it was is in world-before-update")
            } else {
                "the server is starting".into()
            },
        );
        Ok(())
    }

    fn ask_setup(&self) {
        let s = Setup::default();
        host::ask(
            "setup",
            "new Minecraft server",
            vec![
                field("motd", "Name", "shown in the list of servers", s.motd),
                field(
                    "owner",
                    "Your name",
                    "in Minecraft: may join and use every command; can be empty",
                    "",
                ),
                choice(
                    "who",
                    "Who may join",
                    "with a bought Minecraft in any case",
                    &[LISTED, EVERYONE],
                    LISTED,
                ),
                choice("mode", "Game mode", "", &MODES, &s.mode),
                choice("difficulty", "Difficulty", "", &LEVELS, &s.difficulty),
                field("seed", "World seed", "empty = a random world", ""),
                toggle(
                    "internet",
                    "Internet",
                    "yes = opens a port on your router · no = only at home",
                    s.internet,
                ),
            ],
        );
    }

    fn ask_settings(&self, s: &Setup) {
        host::ask(
            "settings",
            "settings (the server restarts)",
            vec![
                field("motd", "Name", "shown in the list of servers", &s.motd),
                choice(
                    "who",
                    "Who may join",
                    "with a bought Minecraft in any case",
                    &[LISTED, EVERYONE],
                    if s.everyone { EVERYONE } else { LISTED },
                ),
                choice("mode", "Game mode", "for new players", &MODES, &s.mode),
                choice("difficulty", "Difficulty", "", &LEVELS, &s.difficulty),
                field("max", "Most players", "", s.max.to_string()),
                field(
                    "view",
                    "View distance",
                    "2 to 32; less is easier on a small machine",
                    s.view.to_string(),
                ),
                field(
                    "port",
                    "Port",
                    "25565 = nobody has to type it",
                    s.port.to_string(),
                ),
                toggle(
                    "internet",
                    "Internet",
                    "yes = opens a port on your router · no = only at home",
                    s.internet,
                ),
                toggle(
                    "bedrock",
                    "Bedrock",
                    "for phones and consoles; Pumpkin's makers are still working on it",
                    s.bedrock,
                ),
                toggle(
                    "telemetry",
                    "Statistics",
                    "anonymous ones, to Pumpkin's makers",
                    s.telemetry,
                ),
            ],
        );
    }

    /// The values both forms share.
    fn take(s: &mut Setup, v: &Values) {
        s.motd = v.get("motd").trim().into();
        s.everyone = v.get("who") == EVERYONE;
        s.mode = v.get("mode").into();
        s.difficulty = v.get("difficulty").into();
        s.internet = v.yes("internet");
    }

    fn person(&self, ui: &Ui) -> Option<&Person> {
        self.people.iter().find(|p| p.name == ui.row)
    }

    fn header(&self, s: &Setup) -> Vec<Line> {
        let mut l: Vec<Span> = vec![" ".into()];
        match (&self.status, self.pid) {
            (Some(st), _) => {
                l.push(bold("good", "● running"));
                l.push(format!("  {} of {} players", st.players.len(), s.max).into());
                l.push(paint("dim", format!("  Minecraft {}", st.minecraft)));
            }
            (None, Some(_)) => l.push(bold("warn", "● starting…")),
            (None, None) => l.push(bold("dim", "○ stopped")),
        }
        l.push(paint(
            "dim",
            format!("  Pumpkin {}", s.version.split('+').next().unwrap_or("")),
        ));
        if let Some(m) = self.pid.and_then(memory) {
            l.push(paint("dim", format!("  {m} MB of memory")));
        }
        if let Some(n) = &self.newer {
            l.push(bold("accent", format!("  ↑ {} is out: u", n.version)));
        }
        let port = |a: &str| match s.port {
            25565 => a.to_string(),
            p => format!("{a}:{p}"),
        };
        let mut a: Vec<Span> = vec![" Join at ".into()];
        if s.internet && !self.domain.is_empty() {
            a.push(bold("accent", port(&self.domain)));
            a.push(paint(
                "dim",
                format!("   at home also {}", port(&self.home)),
            ));
        } else {
            a.push(bold("accent", port(&self.home)));
            a.push(paint("dim", "   from your home network"));
        }
        let mut v = vec![l.into(), a.into()];
        if s.internet && self.domain.is_empty() {
            v.push(
                paint(
                    "warn",
                    " No domain in Bastion yet: friends need your public IP address (? shows how to get one).",
                )
                .into(),
            );
        }
        v
    }
}

/// In MB.
fn memory(pid: u32) -> Option<u64> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let l = s.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    Some(l.split_whitespace().next()?.parse::<u64>().ok()? / 1024)
}

/// The time without seconds, and the level as a colour: there is little room.
fn log_line(l: &str) -> Line {
    let c = if l.contains(" ERROR ") {
        "bad"
    } else if l.contains(" WARN ") {
        "warn"
    } else if l.contains(" INFO ") {
        "dim"
    } else {
        "text"
    };
    let text = [" INFO ", " WARN ", " ERROR "]
        .iter()
        .find_map(|w| l.split_once(w))
        .filter(|(time, _)| time.trim().len() == 8)
        .map(|(time, rest)| format!("{} {rest}", &time.trim()[..5]))
        .unwrap_or_else(|| l.into());
    paint(c, format!(" {text}")).into()
}

impl Plugin for Pumpkin {
    fn start(&mut self) {
        let i = host::info();
        self.data = i.data.into();
        self.domain = i.domain;
        self.home = home_address();
        self.setup = host::load("setup");
        self.queue = host::load("queue").unwrap_or_default();
        fetch::tidy(&self.data.join("cache"));
        self.look();
    }

    fn tick(&mut self) {
        self.ticks += 1;
        if let Some(r) = self.fetching.as_ref().and_then(Fetching::finished) {
            let v = self.fetching.take().map(|f| f.release.version);
            tell(r.and_then(|_| self.fetched(v.unwrap_or_default())));
        }
        self.look();
        // once when it is opened, and every six hours
        if self.ticks % 21600 == 3
            && let Some(s) = &self.setup
            && let Ok(r) = fetch::latest()
        {
            self.newer = (r.version != s.version && self.program().is_file()).then_some(r);
        }
    }

    fn view(&mut self, ui: &Ui) -> View {
        if let Some(f) = &self.fetching {
            let (part, all) = (f.part(), f.release.size as f64 / 1e6);
            return View::new("Minecraft")
                .with(Block::Space)
                .with(Block::text(format!(
                    " Fetching Pumpkin {} from its makers. You can go elsewhere, but keep Bastion open.",
                    f.release.version
                )))
                .with(Block::Space)
                // not a `Block::bar`, which turns red when it is full
                .with(Block::text(vec![
                    paint("good", format!(" {}", "█".repeat((part * 40.0) as usize))),
                    paint("dim", "░".repeat(40 - (part * 40.0) as usize)),
                    format!("  {:.0} of {all:.0} MB", part * all).into(),
                ]));
        }
        let Some(s) = &self.setup else {
            return View::new("Minecraft")
                .with(Block::lines([
                    "".into(),
                    bold("text", " Your own Minecraft server.").into(),
                    "".into(),
                    " It runs Pumpkin, a server written in Rust that needs little memory.".into(),
                    " Press Enter, answer a few questions, and it is set up: fetched, started, reachable.".into(),
                    "".into(),
                    paint("dim", " Pumpkin is still being worked on: some things of the original game are missing, and worlds may").into(),
                    paint("dim", " have problems after updates. By starting it you accept Minecraft's EULA (minecraft.net/eula).").into(),
                ]))
                .hint("Enter", "set it up");
        };
        if !self.program().is_file() {
            return View::new("Minecraft")
                .with(Block::lines([
                    "".into(),
                    " The settings are there, but Pumpkin itself is not: the download did not finish, or this is a restored backup.".into(),
                ]))
                .hint("Enter", "fetch it");
        }
        let head = self.header(s);
        let room = usize::from(ui.height).saturating_sub(head.len() + 7).max(3);
        let from = self.console.len().saturating_sub(room);
        let rows = self
            .people
            .iter()
            .map(|p| {
                let state = if p.online {
                    paint("good", "● playing")
                } else if p.banned {
                    paint("bad", "banned")
                } else if p.listed || p.operator || s.everyone {
                    paint("dim", "may join")
                } else {
                    paint("dim", "not on the list")
                };
                let rights = if p.operator { "all commands" } else { "" };
                Row::new(
                    &p.name,
                    [
                        p.name.as_str().into(),
                        state.into(),
                        paint("accent2", rights).into(),
                    ],
                )
            })
            .collect();
        let mut people = Block::table("people", "People", &["Name", "", "Rights"], rows);
        if let Block::Table { empty, .. } = &mut people {
            *empty = "nobody yet: a lets someone in".into();
        }
        let console = Block::Text {
            lines: self.console[from..].iter().map(|l| log_line(l)).collect(),
            wrap: false,
        };
        let v = View::new("Minecraft")
            .with(Block::lines(head))
            .with(Block::Columns {
                columns: vec![vec![people], vec![Block::panel("Console", vec![console])]],
            });
        let v = if self.pid.is_some() {
            let v = v
                .hint("a", "add")
                .hint("o", "operator")
                .hint("b", "ban")
                .hint("d", "remove")
                .hint("c", "chat")
                .hint("s", "stop")
                .hint("r", "restart");
            if self.people.iter().any(|p| p.online) {
                v.hint("k", "kick")
            } else {
                v
            }
        } else {
            v.hint("s", "start")
        };
        v.hint("e", "settings").hint("u", "update")
    }

    fn key(&mut self, key: &str, ui: &Ui) {
        if self.fetching.is_some() {
            return;
        }
        let Some(s) = self.setup.clone() else {
            if key == "enter" {
                self.ask_setup();
            }
            return;
        };
        if !self.program().is_file() {
            if key == "enter" {
                self.fetch();
            }
            return;
        }
        let playing = self.status.as_ref().map_or(0, |s| s.players.len());
        let away = if playing == 0 {
            String::new()
        } else {
            format!(" {playing} playing now will be thrown out.")
        };
        match key {
            "e" => return self.ask_settings(&s),
            "s" if self.pid.is_none() => {
                tell(self.launch());
                return self.look();
            }
            "s" if playing > 0 => return host::confirm("stop", format!("Stop the server?{away}")),
            "s" => return self.confirm("stop"),
            "r" if playing > 0 => {
                return host::confirm("restart", format!("Restart the server?{away}"));
            }
            "r" => return self.restart(),
            "u" => {
                let Some(r) = tell(fetch::latest()) else {
                    return;
                };
                if r.version == s.version {
                    return host::notify(true, format!("{} is the newest", s.version));
                }
                host::confirm(
                    "update",
                    format!(
                        "Update to {} ({} MB)? The world is copied first.{away}",
                        r.version,
                        r.size / 1_000_000
                    ),
                );
                self.newer = Some(r);
                return;
            }
            "a" | "c" | "o" | "k" | "b" | "d" => {}
            _ => return,
        }
        if self.status.is_none() {
            return host::notify(false, "the server is not running (s starts it)");
        }
        match key {
            "a" => host::ask(
                "add",
                "let someone in",
                vec![
                    field("name", "Minecraft name", "", ""),
                    toggle("op", "May use every command", "", false),
                ],
            ),
            "c" => host::ask(
                "say",
                "chat or command",
                vec![field(
                    "text",
                    "Text",
                    "to everybody · with / in front it is a command: /time set day",
                    "",
                )],
            ),
            _ => {
                let Some(p) = self.person(ui).cloned() else {
                    return;
                };
                let n = &p.name;
                match key {
                    "o" if p.operator => drop(self.send(&format!("deop {n}"))),
                    "o" => host::confirm(&format!("op {n}"), format!("May {n} use every command?")),
                    "k" if p.online => host::confirm(&format!("kick {n}"), format!("Kick {n}?")),
                    "k" => host::notify(false, format!("{n} is not playing")),
                    "b" if p.banned => drop(self.send(&format!("pardon {n}"))),
                    "b" => host::confirm(&format!("ban {n}"), format!("Ban {n}?")),
                    _ if p.listed => drop(self.send(&format!("whitelist remove {n}"))),
                    _ => host::notify(false, format!("{n} is not on the list")),
                }
            }
        }
    }

    fn confirm(&mut self, id: &str) {
        match id {
            "stop" => {
                // stays off until it is started again
                let r = self.stop().and_then(|_| {
                    host::close("java")?;
                    host::close("bedrock")?;
                    host::close("bedrock-signal")
                });
                if tell(r).is_some() {
                    host::notify(true, "stopped, the world is saved");
                }
                self.look();
            }
            "restart" => self.restart(),
            "update" => {
                if let Some(r) = self.newer.clone() {
                    self.begin(r);
                }
            }
            // only ever made in `key`, from a name the server knows
            command => {
                self.send(command);
            }
        }
    }

    fn form(&mut self, id: &str, v: &Values) {
        match id {
            "setup" => {
                let owner = v.get("owner").trim();
                if !owner.is_empty() && !server::valid_name(owner) {
                    return host::notify(false, format!("'{owner}' is not a Minecraft name"));
                }
                let mut s = Setup::default();
                Self::take(&mut s, v);
                s.seed = v.get("seed").trim().into();
                let (Some(ask), Some(secret)) = (free_port(25585), tell(server::secret())) else {
                    return;
                };
                (s.ask_port, s.secret) = (ask, secret);
                if let Err(e) = std::net::TcpListener::bind(("0.0.0.0", s.port)) {
                    match free_port(s.port + 1) {
                        Some(p) => s.port = p,
                        None => return host::notify(false, format!("port {}: {e}", s.port)),
                    }
                }
                self.queue.clear();
                if !owner.is_empty() {
                    self.queue.push(format!("whitelist add {owner}"));
                    self.queue.push(format!("op {owner}"));
                }
                // first the download: without it there is nothing to set up
                self.fetch();
                if self.fetching.is_some() {
                    self.setup = Some(s);
                    self.keep();
                }
            }
            "settings" => {
                let Some(old) = self.setup.clone() else {
                    return;
                };
                let mut s = old.clone();
                Self::take(&mut s, v);
                (s.bedrock, s.telemetry) = (v.yes("bedrock"), v.yes("telemetry"));
                match (
                    v.get("max").parse(),
                    v.get("view").parse(),
                    v.get("port").parse(),
                ) {
                    (Ok(m @ 1..=1000), Ok(d @ 2..=32), Ok(p @ 1024..)) => {
                        (s.max, s.view, s.port) = (m, d, p)
                    }
                    _ => {
                        return host::notify(
                            false,
                            "not saved: 1 to 1000 players, a view distance of 2 to 32, a port from 1024",
                        );
                    }
                }
                if s.port != old.port && std::net::TcpListener::bind(("0.0.0.0", s.port)).is_err() {
                    return host::notify(false, format!("not saved: port {} is taken", s.port));
                }
                if s == old {
                    return;
                }
                // the world remembers these two itself
                if s.difficulty != old.difficulty {
                    self.queue
                        .push(format!("difficulty {}", s.difficulty.to_lowercase()));
                }
                if s.mode != old.mode {
                    self.queue
                        .push(format!("defaultgamemode {}", s.mode.to_lowercase()));
                }
                self.setup = Some(s);
                self.keep();
                if self.pid.is_some() {
                    self.restart();
                    host::notify(true, "saved, the server restarts");
                } else {
                    host::notify(true, "saved");
                }
            }
            "add" => {
                let n = v.get("name").trim();
                if !server::valid_name(n) {
                    return host::notify(false, format!("'{n}' is not a Minecraft name"));
                }
                self.send(&format!("whitelist add {n}"));
                if v.yes("op") {
                    self.send(&format!("op {n}"));
                }
            }
            "say" => {
                let t = v.get("text").trim();
                match t.strip_prefix('/') {
                    _ if t.is_empty() => {}
                    Some(c) => drop(self.send(c)),
                    None => drop(self.send(&format!("say {t}"))),
                }
            }
            _ => {}
        }
    }
}

plugin!(
    Pumpkin,
    r#"{
        "id": "pumpkin", "name": "Minecraft", "icon": "▩", "version": "0.1.1", "api": 2,
        "author": "ZexCloud",
        "about": "a Minecraft server in a minute, with Pumpkin (pumpkinmc.org), written in Rust",
        "refresh": 1,
        "permissions": ["net:api.github.com", "net:github.com", "net:snapshot.debian.org", "run:curl",
            "run:./cache/start", "service", "open"]
    }"#
);
