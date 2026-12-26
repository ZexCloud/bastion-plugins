//! A Minecraft server in a section of Bastion. The server is Pumpkin (https://pumpkinmc.org), written
//! in Rust, and so is this: it fetches Pumpkin's own release, writes its settings, keeps it running
//! and shows who plays. Pumpkin itself is a program of its own (GPL-3.0), not part of this plugin.

mod fetch;
mod lib_c;
mod ppm;
mod server;
mod stats;

use bastion_plugin::*;
use fetch::{Fetching, Release};
use ppm::{Offer, Ppm, Report, State};
use server::{Person, Setup, Status};
use stats::Stats;
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, channel},
};

const SERVICE: &str = "server";
/// In the plugin's folder. `cache` is not in the backups: it can be fetched again.
const PROGRAM: &str = "./cache/pumpkin";
/// A script that starts it, see `lib_c`.
const START: &str = "./cache/start";
const MODES: [&str; 3] = ["Survival", "Creative", "Adventure"];
const LEVELS: [&str; 4] = ["Peaceful", "Easy", "Normal", "Hard"];
const LISTED: &str = "people I add";
const EVERYONE: &str = "everyone";

/// Something ppm does meanwhile.
struct Work {
    what: String,
    done: Receiver<Result<Done, String>>,
}
enum Done {
    Found(Vec<Offer>),
    /// the server's plugins are others now; what to tell
    Changed(String),
}

#[derive(Default)]
struct Pumpkin {
    data: PathBuf,
    domain: String,
    setup: Option<Setup>,
    fetching: Option<Fetching>,
    work: Option<Work>,
    /// what to tell the server once it answers
    queue: Vec<String>,
    pid: Option<u32>,
    status: Option<Status>,
    people: Vec<Person>,
    console: Vec<String>,
    stats: Stats,
    /// bytes
    world: u64,
    files: Vec<ppm::File>,
    states: Vec<State>,
    report: Report,
    /// the process `report` is about
    reported: u32,
    /// it should run: started, and not stopped by the user
    on: bool,
    /// the plugins changed since the server started
    stale: bool,
    /// the marketplace is on the screen, with what was looked for
    market: Option<(String, Vec<Offer>)>,
    /// versions to choose from
    offers: Vec<Release>,
    /// a newer release that was found
    newer: Option<Release>,
    /// waits for an answer
    chosen: Option<Release>,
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
        self.stats.look(self.pid);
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
        let mut all = host::printed(SERVICE, 2000);
        if let Some(v) = all.iter().rev().find_map(|l| stats::speed(l)) {
            self.stats.speed = self.status.as_ref().map(|_| v);
        }
        self.learn(&all);
        // asked for by `tick`, not by the user
        all.retain(|l| stats::speed(l).is_none() && !l.trim().is_empty());
        self.console = all;
    }

    /// What Pumpkin says about its plugins when it starts. In a long life that scrolls away, so it
    /// is kept.
    fn learn(&mut self, printed: &[String]) {
        let pid = self.pid.unwrap_or(0);
        let started = printed
            .iter()
            .any(|l| l.contains(" INFO Starting Pumpkin "));
        if pid != 0 && started {
            let r = ppm::report(printed);
            if self.reported != pid || r != self.report {
                (self.report, self.reported) = (r, pid);
                host::save("report", (&self.report, pid));
            }
        }
        self.files = ppm::files(&self.data);
        self.states = if self.reported == pid && pid != 0 {
            ppm::states(&self.files, &self.report)
        } else {
            let of = |f: &ppm::File| if f.on { State::Later } else { State::Off };
            self.files.iter().map(of).collect()
        };
    }

    fn playing(&self) -> usize {
        self.status.as_ref().map_or(0, |s| s.players.len())
    }

    /// The plugins changed. With nobody there the server can restart at once.
    fn plugins_changed(&mut self) {
        if self.pid.is_none() {
            self.look();
        } else if self.playing() == 0 {
            self.restart();
        } else {
            self.stale = true;
            self.look();
        }
    }

    fn work(&mut self, what: &str, f: impl FnOnce(Ppm) -> Result<Done, String> + Send + 'static) {
        if self.work.is_some() {
            return host::notify(false, "one thing at a time: ppm is still busy");
        }
        let (tx, done) = channel();
        let p = Ppm::new(&self.data);
        std::thread::spawn(move || tx.send(f(p)));
        self.work = Some(Work {
            what: what.into(),
            done,
        });
    }

    fn search(&mut self, text: &str) {
        let t = text.to_string();
        self.market = Some((t.clone(), vec![]));
        self.work("asking the marketplace", move |p| {
            p.search(&t).map(Done::Found)
        });
    }

    fn worked(&mut self) {
        let Some(r) = self.work.as_ref().and_then(|w| w.done.try_recv().ok()) else {
            return;
        };
        self.work = None;
        match r {
            Err(e) => host::notify(false, e),
            Ok(Done::Found(v)) => {
                if let Some(m) = &mut self.market {
                    m.1 = v;
                }
            }
            Ok(Done::Changed(m)) => {
                host::notify(true, m);
                self.plugins_changed();
            }
        }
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
        self.stale = false;
        self.on = true;
        host::save("on", true);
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

    /// Fetch the version that was set up once more.
    fn fetch_again(&mut self) {
        let Some(s) = self.setup.clone() else { return };
        let Some(v) = tell(fetch::offers()) else {
            return;
        };
        let same = v
            .iter()
            .find(|r| r.version == s.version)
            .or_else(|| v.iter().find(|r| r.nightly == s.nightly));
        if let Some(r) = same {
            self.begin(r.clone());
        }
    }

    fn begin(&mut self, r: Release) {
        // next to the one in use, which is replaced when this one is complete
        let to = self.data.join("cache/pumpkin.new");
        self.fetching = tell(Fetching::begin(r, &to));
    }

    fn fetched(&mut self, new: Release) -> Result<(), String> {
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
            s.version = new.version.clone();
            s.minecraft = new.minecraft.clone();
            s.bedrock_version = new.bedrock;
            s.nightly = new.nightly;
        }
        self.newer = None;
        self.keep();
        self.launch()?;
        let join = match new.minecraft.as_str() {
            "" => String::new(),
            m => format!(": join with Minecraft Java {m}"),
        };
        host::notify(
            true,
            if had {
                format!(
                    "now {}{join}. The world as it was is in world-before-update",
                    new.version
                )
            } else {
                format!("the server is starting{join}")
            },
        );
        Ok(())
    }

    /// Which Pumpkin, and so which Minecraft?
    fn version_field(&self, now: Option<&str>) -> Field {
        let l: Vec<String> = self.offers.iter().map(Release::label).collect();
        let of: Vec<&str> = l.iter().map(String::as_str).collect();
        let now = now.filter(|n| of.contains(n)).or(of.first().copied());
        choice(
            "version",
            "Version",
            "players need exactly this one · nightly = newest, less tested",
            &of,
            now.unwrap_or(""),
        )
    }

    fn ask_setup(&mut self) {
        let s = Setup::default();
        let Some(v) = tell(fetch::offers()) else {
            return;
        };
        self.offers = v;
        host::ask(
            "setup",
            "new Minecraft server",
            vec![
                self.version_field(None),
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

    /// The lines at the top: how it is, how to join, what to do.
    fn header(&self, s: &Setup) -> Vec<Line> {
        let mut l: Vec<Span> = vec![" ".into()];
        match (&self.status, self.pid) {
            (Some(_), _) => {
                l.push(bold("good", "● running"));
                l.push(format!(" for {}", stats::duration(self.stats.uptime)).into());
            }
            (None, Some(_)) => l.push(bold("warn", "● starting…")),
            (None, None) if self.on => l.push(bold("bad", "✗ it ended by itself")),
            (None, None) => l.push(bold("dim", "○ stopped")),
        }
        l.push(paint("dim", format!("   Pumpkin {}", s.version_words())));
        if let Some(n) = &self.newer {
            l.push(bold("accent", format!("   ↑ {} is out: u", n.label())));
        }
        let port = |a: &str| match s.port {
            25565 => a.to_string(),
            p => format!("{a}:{p}"),
        };
        // the version first: with another one nobody gets in
        let minecraft = self
            .status
            .as_ref()
            .map_or(s.minecraft.as_str(), |s| &s.minecraft);
        let mut a: Vec<Span> = vec![" ".into()];
        if !minecraft.is_empty() {
            a.push(bold("accent", format!("Minecraft Java {minecraft}")));
            a.push(paint("dim", ", no other version · "));
        }
        a.push("join at ".into());
        if s.internet && !self.domain.is_empty() {
            a.push(bold("accent", port(&self.domain)));
            a.push(paint(
                "dim",
                format!(" (at home also {})", port(&self.home)),
            ));
        } else {
            a.push(bold("accent", port(&self.home)));
            a.push(paint("dim", " (at home)"));
        }
        let mut v = vec![l.into(), a.into()];
        if s.bedrock && !s.bedrock_version.is_empty() {
            v.push(
                paint(
                    "dim",
                    format!(
                        " Phones and consoles: Bedrock 1.{}, port {}",
                        s.bedrock_version,
                        server::BEDROCK
                    ),
                )
                .into(),
            );
        }
        if s.internet && self.domain.is_empty() {
            v.push(
                paint(
                    "warn",
                    " No domain in Bastion yet: friends need your public IP address (? shows how to get one).",
                )
                .into(),
            );
        }
        if self.on && self.pid.is_none() {
            let why = self.console.iter().rev().find(|l| l.contains(" ERROR "));
            if let Some((_, w)) = why.and_then(|l| l.split_once(" ERROR ")) {
                v.push(paint("bad", format!(" It said: {w}")).into());
            }
            v.push(
                paint(
                    "warn",
                    " Bastion starts it again, more and more seldom. r tries now, s gives up",
                )
                .into(),
            );
        }
        for st in &self.states {
            if let State::Asks(n) = st {
                v.push(
                    paint(
                        "warn",
                        format!(
                            " ! The plugin {n} waits for permissions: choose it (→) and press Enter"
                        ),
                    )
                    .into(),
                );
            }
        }
        if self.stale {
            v.push(
                paint(
                    "warn",
                    " ! The plugins changed: r restarts the server with them",
                )
                .into(),
            );
        }
        if let Some(w) = &self.work {
            v.push(bold("accent", format!(" … {}", w.what)).into());
        }
        v
    }

    /// Players, processor, memory, speed, side by side.
    fn cards(&self, s: &Setup) -> Block {
        let online = self.status.as_ref().map_or(&[][..], |s| &s.players);
        let names = match online {
            [] => paint("dim", " nobody is playing").into(),
            v => Line::from(format!(" {}", v.join(", "))),
        };
        let chart = |title: String, v: &std::collections::VecDeque<f64>| Block::Chart {
            title,
            values: v.iter().copied().collect(),
        };
        let (cpu, mem) = (
            self.stats.cpu.back().copied().unwrap_or(0.0),
            self.stats.memory.back().copied().unwrap_or(0.0),
        );
        let speed: Vec<Line> = match self.stats.speed {
            Some((tps, ms)) => {
                let (c, w) = match tps {
                    t if t >= 18.0 => ("good", "smooth"),
                    t if t >= 15.0 => ("warn", "a bit slow"),
                    _ => ("bad", "too slow"),
                };
                vec![
                    vec![" ".into(), bold(c, w)].into(),
                    paint("dim", format!(" {tps:.1} of 20 ticks/s")).into(),
                    paint("dim", format!(" {ms:.1} of 50 ms used")).into(),
                ]
            }
            None => vec![paint("dim", " measuring…").into()],
        };
        Block::Columns {
            columns: vec![
                vec![Block::panel(
                    &format!("Players {} of {}", online.len(), s.max),
                    // as high as the others
                    vec![Block::lines([names, "".into(), "".into()])],
                )],
                vec![chart(format!("Processor {cpu:.0}%"), &self.stats.cpu)],
                vec![chart(
                    format!(
                        "Memory {mem:.0} MB, {:.0}%",
                        mem / stats::total_memory().max(1.0) * 100.0
                    ),
                    &self.stats.memory,
                )],
                vec![Block::panel("Speed", vec![Block::lines(speed)])],
            ],
        }
    }

    /// The same in one line, where there is no room for more.
    fn short(&self, s: &Setup) -> Line {
        let mut t = format!(
            " {} of {} playing · processor {:.0}% · memory {:.0} MB",
            self.playing(),
            s.max,
            self.stats.cpu.back().unwrap_or(&0.0),
            self.stats.memory.back().unwrap_or(&0.0),
        );
        if let Some((tps, _)) = self.stats.speed {
            t += &format!(" · {tps:.1} of 20 ticks/s");
        }
        t.into()
    }

    fn people_table(&self, s: &Setup) -> Block {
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
        table("people", "People", rows, "nobody yet: a lets someone in")
    }

    fn plugins_table(&self) -> Block {
        let rows = self
            .files
            .iter()
            .zip(&self.states)
            .map(|(f, s)| {
                let (c, w) = match s {
                    State::Works => ("good", "● on".to_string()),
                    State::Off => ("dim", "○ off".into()),
                    State::Asks(_) => ("warn", "! wants permissions: Enter".into()),
                    State::Failed(_) => ("bad", "✗ does not work: Enter".into()),
                    State::Later if self.pid.is_some() => ("dim", "on after a restart".into()),
                    State::Later => ("dim", "on when the server runs".into()),
                };
                Row::new(
                    &f.stem,
                    [
                        f.name.as_str().into(),
                        paint("dim", f.version.as_str()).into(),
                        paint(c, w).into(),
                    ],
                )
            })
            .collect();
        let on = self.states.iter().filter(|s| **s == State::Works).count();
        let title = match self.files.len() {
            0 => "Plugins".into(),
            n => format!("Plugins {on} of {n} on"),
        };
        table("plugins", &title, rows, "none: p shows what there is")
    }

    fn market_view(&self, text: &str, v: &[Offer], wide: bool) -> View {
        let have = |o: &Offer| self.files.iter().any(|f| f.name == o.name);
        let rows = v
            .iter()
            .map(|o| {
                let mut c: Vec<Line> = vec![
                    o.name.as_str().into(),
                    paint("dim", o.version.as_deref().unwrap_or("")).into(),
                    paint("dim", format!("{}×", o.downloads)).into(),
                ];
                if wide {
                    c.push(o.category.as_deref().unwrap_or("").into());
                    c.push(paint("dim", format!("by {}", o.dev_name)).into());
                }
                c.push(paint("good", if have(o) { "✓ you have it" } else { "" }).into());
                Row::new(&o.public_id, c)
            })
            .collect();
        let title = match (self.work.is_some(), text) {
            (true, _) => "asking the marketplace…".to_string(),
            (_, "") => format!("{} free plugins, the most fetched first", v.len()),
            (_, t) => format!("{} free plugins for '{t}'", v.len()),
        };
        let empty = if self.work.is_some() {
            "…"
        } else {
            "nothing found: f looks for something else"
        };
        View::new("Plugins for your Minecraft server")
            .with(Block::text(paint(
                "dim",
                " From market.pumpkinmc.org, through ppm. Pumpkin runs them in a sandbox and asks you before one gets permissions.",
            )))
            .with(table("market", &title, rows, empty))
            .hint("Enter", "get it")
            .hint("f", "search")
            .hint("Esc", "back")
    }

    fn ask_permissions(&mut self, plugin: &str) {
        let Some((_, wants)) = self.report.asks.iter().find(|a| a.0 == plugin) else {
            return host::notify(false, "restart the server (r) to see what it wants");
        };
        let fields = wants
            .iter()
            .take(12)
            .map(|(p, what)| {
                let what = what.trim_start_matches("Allows the plugin to ");
                toggle(p, p, what, true)
            })
            .collect();
        host::ask(
            &format!("allow {plugin}"),
            &format!("may {plugin} do this?"),
            fields,
        );
    }

    fn allow(&mut self, plugin: &str, v: &Values) -> Result<(), String> {
        let wants = self.report.asks.iter().find(|a| a.0 == plugin);
        let (yes, no): (Vec<String>, Vec<String>) = wants
            .map(|a| a.1.iter().map(|p| p.0.clone()).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .partition(|p| v.yes(p));
        let file = self.data.join("pumpkin.toml");
        let old = std::fs::read_to_string(&file).map_err(|e| format!("pumpkin.toml: {e}"))?;
        // written over, so that it stays readable by its owner alone
        std::fs::write(&file, server::allow(&old, plugin, &yes, &no)?)
            .map_err(|e| format!("pumpkin.toml: {e}"))?;
        self.plugins_changed();
        Ok(())
    }

    fn change_version(&mut self, r: Release) {
        host::confirm(
            "version",
            format!(
                "{}, {} MB? The world is copied first.{}",
                r.label(),
                r.size / 1_000_000,
                self.away()
            ),
        );
        self.chosen = Some(r);
    }

    fn away(&self) -> String {
        match self.playing() {
            0 => String::new(),
            n => format!(" {n} playing will be thrown out."),
        }
    }

    fn market_key(&mut self, key: &str, ui: &Ui) {
        match key {
            "esc" | "p" => self.market = None,
            "f" => host::ask(
                "search",
                "search plugins",
                vec![field("text", "Search", "a name or a word; empty = all", "")],
            ),
            "enter" => {
                let Some((_, v)) = &self.market else { return };
                let Some(o) = v.iter().find(|o| o.public_id == ui.row) else {
                    return;
                };
                let (id, name) = (o.public_id.clone(), o.name.clone());
                self.work(&format!("getting {name}"), move |p| {
                    p.install(&id)
                        .map(|_| Done::Changed(format!("{name} is there")))
                });
            }
            _ => {}
        }
    }

    /// Keys for the chosen plugin. Says whether it was one.
    fn plugin_key(&mut self, key: &str, ui: &Ui) -> bool {
        if ui.table != "plugins" || !["enter", "space", "d", "U", "n"].contains(&key) {
            return false;
        }
        if key == "n" {
            self.work("updating the plugins", |p| {
                p.update()
                    .map(|_| Done::Changed("the plugins are up to date".into()))
            });
            return true;
        }
        let i = self.files.iter().position(|f| f.stem == ui.row);
        let Some((f, s)) = i.map(|i| (self.files[i].clone(), self.states[i].clone())) else {
            return true;
        };
        match (key, s) {
            ("enter", State::Asks(n)) => self.ask_permissions(&n),
            ("enter", State::Failed(why)) => host::notify(false, format!("{}: {why}", f.name)),
            ("enter", _) => host::notify(true, "space switches it on or off"),
            ("space", _) => {
                if tell(ppm::switch(&self.data, &f).map_err(|e| e.to_string())).is_some() {
                    host::notify(
                        true,
                        format!("{} is {}", f.name, if f.on { "off" } else { "on" }),
                    );
                    self.plugins_changed();
                }
            }
            ("d", _) => host::confirm(
                &format!("unplug {}", f.stem),
                format!("Remove the plugin {}? What it kept stays.", f.name),
            ),
            _ => {}
        }
        true
    }
}

/// `26.4.1` → 26, 4, 1
fn number(v: &str) -> Vec<u32> {
    v.split('.').filter_map(|p| p.parse().ok()).collect()
}

fn table(id: &str, title: &str, rows: Vec<Row>, none: &str) -> Block {
    let mut t = Block::table(id, title, &[], rows);
    if let Block::Table { empty, .. } = &mut t {
        *empty = none.into();
    }
    t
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
        if let Some(s) = &mut self.setup {
            s.fill_in();
        }
        // not kept before 0.2.0
        self.on = host::load("on").unwrap_or(host::running(SERVICE).is_some());
        if let Some((r, pid)) = host::load("report") {
            (self.report, self.reported) = (r, pid);
        }
        self.world = stats::size(&self.data.join("world"));
        fetch::tidy(&self.data.join("cache"));
        self.look();
    }

    fn tick(&mut self) {
        self.ticks += 1;
        if let Some(r) = self.fetching.as_ref().and_then(Fetching::finished) {
            let v = self.fetching.take().map(|f| f.release);
            tell(r.and_then(|_| self.fetched(v.unwrap_or_default())));
        }
        self.worked();
        if self.status.is_some() && self.ticks % 10 == 1 {
            // answers in what it prints
            let _ = host::input(SERVICE, "tps");
        }
        if self.ticks.is_multiple_of(60) {
            self.world = stats::size(&self.data.join("world"));
        }
        self.look();
        // once when it is opened, and every six hours
        if self.ticks % 21600 == 3
            && let Some(s) = &self.setup
            && self.program().is_file()
            && let Ok(v) = fetch::offers()
        {
            self.newer = v
                .into_iter()
                .find(|r| r.nightly == s.nightly)
                .filter(|r| r.version != s.version);
        }
    }

    fn view(&mut self, ui: &Ui) -> View {
        if let Some(f) = &self.fetching {
            let (part, all) = (f.part(), f.release.size as f64 / 1e6);
            return View::new("Minecraft")
                .with(Block::Space)
                .with(Block::text(format!(
                    " Fetching {} from Pumpkin's makers. You can go elsewhere, but keep Bastion open.",
                    f.release.label()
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
                    " Press Enter, choose the version, answer a few questions, and it is set up.".into(),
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
        if let Some((text, v)) = &self.market {
            return self.market_view(text, v, ui.width >= 90);
        }
        let mut head = self.header(s);
        let cards = self.pid.is_some() && ui.width >= 90 && ui.height >= 26;
        if self.pid.is_some() && !cards {
            head.push(self.short(s));
        }
        let used = head.len() + 4 + if cards { 5 } else { 0 };
        let room = usize::from(ui.height).saturating_sub(used).max(3);
        let from = self.console.len().saturating_sub(room);
        let console = Block::Text {
            lines: self.console[from..].iter().map(|l| log_line(l)).collect(),
            wrap: false,
        };
        let mut v = View::new(format!("Minecraft · world {} MB", self.world / 1_000_000)).with(
            Block::Text {
                lines: head,
                wrap: false,
            },
        );
        if cards {
            v = v.with(self.cards(s));
        }
        let mut v = v.with(Block::Columns {
            columns: vec![
                vec![self.people_table(s), self.plugins_table()],
                vec![Block::panel("Console", vec![console])],
            ],
        });
        if ui.table == "plugins" && !self.files.is_empty() {
            v = v
                .hint("space", "on/off")
                .hint("d", "remove")
                .hint("n", "update");
        } else if self.pid.is_some() {
            v = v
                .hint("a", "add")
                .hint("o", "op")
                .hint("b", "ban")
                .hint("d", "remove");
            if self.playing() > 0 {
                v = v.hint("k", "kick");
            }
        }
        if !self.files.is_empty() {
            v = v.hint("→", "list");
        }
        v = v.hint("p", "plugins");
        v = if self.pid.is_some() {
            if ui.table != "plugins" {
                v = v.hint("c", "chat");
            }
            v.hint("s", "stop").hint("r", "restart")
        } else if self.on {
            v.hint("s", "give up").hint("r", "try again")
        } else {
            v.hint("s", "start")
        };
        v.hint("e", "settings").hint("u", "version")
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
                self.fetch_again();
            }
            return;
        }
        if self.market.is_some() {
            return self.market_key(key, ui);
        }
        if self.plugin_key(key, ui) {
            return;
        }
        let (playing, away) = (self.playing(), self.away());
        match key {
            "e" => return self.ask_settings(&s),
            "s" if self.pid.is_none() && !self.on => {
                tell(self.launch());
                return self.look();
            }
            "s" if playing > 0 => return host::confirm("stop", format!("Stop the server?{away}")),
            "s" => return self.confirm("stop"),
            "r" if playing > 0 => {
                return host::confirm("restart", format!("Restart the server?{away}"));
            }
            "r" => return self.restart(),
            "p" => return self.search(""),
            "u" => {
                let Some(v) = tell(fetch::offers()) else {
                    return;
                };
                // an older Minecraft cannot open the world
                self.offers = v
                    .into_iter()
                    .filter(|r| {
                        r.minecraft.is_empty() || number(&r.minecraft) >= number(&s.minecraft)
                    })
                    .collect();
                let now = (self.offers.iter())
                    .find(|r| r.version == s.version)
                    .map(Release::label);
                let f = self.version_field(now.as_deref());
                return host::ask("version", "Pumpkin's version", vec![f]);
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
                self.on = false;
                host::save("on", false);
                if tell(r).is_some() {
                    host::notify(true, "stopped, the world is saved");
                }
                self.look();
            }
            "restart" => self.restart(),
            "version" => {
                if let Some(r) = self.chosen.take() {
                    self.begin(r);
                }
            }
            c if c.starts_with("unplug ") => {
                let stem = c["unplug ".len()..].to_string();
                self.work("removing the plugin", move |p| {
                    p.remove(&stem)
                        .map(|_| Done::Changed(format!("{stem} is removed")))
                });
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
                let label = v.get("version");
                let Some(r) = self.offers.iter().find(|r| r.label() == label).cloned() else {
                    return;
                };
                (s.version, s.minecraft) = (r.version.clone(), r.minecraft.clone());
                (s.bedrock_version, s.nightly) = (r.bedrock.clone(), r.nightly);
                self.begin(r);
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
            "version" => {
                let label = v.get("version");
                let Some(r) = self.offers.iter().find(|r| r.label() == label).cloned() else {
                    return;
                };
                if self.setup.as_ref().is_some_and(|s| s.version == r.version) {
                    return host::notify(true, "that is the one you have");
                }
                self.change_version(r);
            }
            "search" => self.search(v.get("text").trim()),
            a if a.starts_with("allow ") => {
                let n = a["allow ".len()..].to_string();
                if tell(self.allow(&n, v)).is_some() {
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
        "id": "pumpkin", "name": "Minecraft", "icon": "▩", "version": "0.2.0", "api": 2,
        "author": "ZexCloud",
        "about": "a Minecraft server in a minute, with Pumpkin (pumpkinmc.org), written in Rust",
        "refresh": 1,
        "permissions": ["net:api.github.com", "net:github.com", "net:raw.githubusercontent.com", "net:market.pumpkinmc.org", "net:snapshot.debian.org", "run:curl",
            "run:./cache/start", "service", "open"]
    }"#
);
