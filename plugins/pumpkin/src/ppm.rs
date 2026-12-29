//! Plugins for the Minecraft server, through ppm, Pumpkin's own package manager.

use crate::{fetch, lib_c};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

/// A plugin on Pumpkin's marketplace, as ppm lists it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Offer {
    pub public_id: String,
    pub name: String,
    pub version: Option<String>,
    pub category: Option<String>,
    pub dev_name: String,
    pub downloads: i64,
}

/// Runs ppm in the plugin's folder.
#[derive(Clone)]
pub struct Ppm {
    data: PathBuf,
}

impl Ppm {
    pub fn new(data: &Path) -> Self {
        Self { data: data.into() }
    }

    fn cache(&self) -> PathBuf {
        self.data.join("cache")
    }

    /// Fetch ppm when it is missing or a week old.
    fn ready(&self) -> Result<PathBuf, String> {
        let bin = self.cache().join("ppm");
        let age = std::fs::metadata(&bin)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok());
        if age.is_some_and(|a| a < Duration::from_secs(7 * 86400)) {
            return Ok(bin);
        }
        let got = fetch::ppm().and_then(|r| fetch::get(&r, &bin.with_extension("part"), &bin));
        match got {
            // an old one is better than none
            Err(_) if bin.is_file() => Ok(bin),
            r => r.map(|_| bin),
        }
    }

    fn run(&self, args: &[&str]) -> Result<String, String> {
        let bin = self.ready()?;
        let home = self.cache().join("ppm-home");
        std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(self.data.join("plugins")).map_err(|e| e.to_string())?;
        let mut words = lib_c::front(&self.cache());
        words.push(bin.display().to_string());
        let mut c = Command::new(&words[0]);
        c.args(&words[1..])
            .arg("--plugins-dir")
            .arg(self.data.join("plugins"))
            .args(args)
            .current_dir(&self.data)
            // by itself it installs a copy in the user's folder and changes the shell's settings
            .env("PPM_NO_SELF_INSTALL", "1")
            .env("HOME", &home)
            .env("PPM_LOCALE", "en_US")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null());
        let o = c.output().map_err(|e| format!("ppm: {e}"))?;
        let out = String::from_utf8_lossy(&o.stdout).into_owned();
        if o.status.success() {
            return Ok(out);
        }
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        Err(last_line(&err)
            .or_else(|| last_line(&out))
            .unwrap_or_else(|| format!("ppm: {}", o.status)))
    }

    /// Free plugins; the most wanted first. An empty text finds all.
    pub fn search(&self, text: &str) -> Result<Vec<Offer>, String> {
        let mut all: Vec<Offer> = vec![];
        for page in 1..=5 {
            let out = self.run(&[
                "search",
                "--type",
                "free",
                "--limit",
                "100",
                "--page",
                &page.to_string(),
                "--json",
                "--",
                text,
            ])?;
            let v: Vec<Offer> =
                serde_json::from_str(&out).map_err(|_| "ppm sent an unreadable list")?;
            let n = v.len();
            for o in v {
                if valid_id(&o.public_id) && !all.iter().any(|a| a.public_id == o.public_id) {
                    all.push(o);
                }
            }
            if n < 100 {
                break;
            }
        }
        all.sort_by(|a, b| {
            (b.downloads.cmp(&a.downloads)).then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(all)
    }

    pub fn install(&self, id: &str) -> Result<(), String> {
        self.run(&["install", "--", id]).map(|_| ())
    }

    pub fn remove(&self, file: &str) -> Result<(), String> {
        self.run(&["uninstall", "-y", "--", file]).map(|_| ())
    }

    /// The newest version of everything that came from the marketplace. Those that are off stay off.
    pub fn update(&self) -> Result<(), String> {
        let dir = self.data.join("plugins");
        let off: Vec<String> = files(&self.data)
            .into_iter()
            .filter(|f| !f.on)
            .map(|f| f.stem)
            .collect();
        let r = self.run(&["update"]).map(|_| ());
        for s in off {
            let on = dir.join(format!("{s}.wasm"));
            if on.is_file() {
                let _ = std::fs::rename(on, dir.join(format!("{s}{OFF}")));
            }
        }
        r
    }
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() < 40 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// ppm's last word, without the sign in front.
fn last_line(s: &str) -> Option<String> {
    s.lines()
        .map(|l| {
            l.trim_start_matches(|c: char| !c.is_ascii_alphanumeric())
                .trim()
        })
        .rfind(|l| !l.is_empty())
        .map(String::from)
}

/// How ppm names a plugin that is switched off; Pumpkin passes over it.
pub const OFF: &str = ".wasm.deactivated";
/// The file that lets players with an older Minecraft in.
pub const OLDER: &str = "pumpkin-java-multiversion";

/// A plugin's file in the server's folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct File {
    /// the name without the ending
    pub stem: String,
    pub on: bool,
    /// from ppm's list, for those from the marketplace
    pub name: String,
    pub version: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Lock {
    plugins: std::collections::BTreeMap<String, Locked>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Locked {
    name: String,
    version: Option<String>,
    file: String,
}

pub fn files(data: &Path) -> Vec<File> {
    let dir = data.join("plugins");
    let lock: Lock = std::fs::read_to_string(dir.join(".ppm.lock"))
        .ok()
        .and_then(|s| toml::from_str(&s).ok())
        .unwrap_or_default();
    let mut v: Vec<File> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            let (stem, on) = match n.strip_suffix(OFF) {
                Some(s) => (s, false),
                None => (n.strip_suffix(".wasm")?, true),
            };
            let l = lock
                .plugins
                .values()
                .find(|l| l.file.trim_end_matches(OFF).trim_end_matches(".wasm") == stem);
            Some(File {
                stem: stem.into(),
                on,
                name: match l {
                    Some(l) => l.name.clone(),
                    None if stem == OLDER => "Older Minecraft versions".into(),
                    None => stem.into(),
                },
                version: l.and_then(|l| l.version.clone()).unwrap_or_default(),
            })
        })
        .collect();
    v.sort_by_key(|f| f.name.to_lowercase());
    v
}

pub fn switch(data: &Path, f: &File) -> std::io::Result<()> {
    let dir = data.join("plugins");
    let (on, off) = (
        dir.join(format!("{}.wasm", f.stem)),
        dir.join(format!("{}{OFF}", f.stem)),
    );
    if f.on {
        std::fs::rename(on, off)
    } else {
        std::fs::rename(off, on)
    }
}

/// What Pumpkin said about its plugins when it started.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// name and version
    pub loaded: Vec<(String, String)>,
    /// file name without ending, and why
    pub failed: Vec<(String, String)>,
    /// name, and what it wants to do: permission and explanation
    pub asks: Vec<(String, Vec<(String, String)>)>,
    /// names of those that were turned away for their permissions
    pub denied: Vec<String>,
}

fn quoted(s: &str) -> Option<&str> {
    s.split('"').nth(1)
}

/// From what it printed; only its last start counts.
pub fn report(lines: &[String]) -> Report {
    let from = lines
        .iter()
        .rposition(|l| l.contains(" INFO Starting Pumpkin "))
        .unwrap_or(0);
    let mut r = Report::default();
    let mut l = lines[from..].iter().peekable();
    while let Some(s) = l.next() {
        if let Some((_, rest)) = s.split_once(" ERROR Failed to load plugin from ") {
            let Some(path) = quoted(rest) else { continue };
            let file = path.rsplit('/').next().unwrap_or(path);
            let why = rest.split_once("\": ").map_or("", |w| w.1);
            r.failed
                .push((file.trim_end_matches(".wasm").into(), plain(why)));
        } else if let Some((_, rest)) = s.split_once(" INFO Loaded ") {
            // "Loaded name (1.0)", not "Loaded 2 function(s)"
            if let Some((name, v)) = rest.strip_suffix(')').and_then(|r| r.split_once(" ("))
                && !name.contains(' ')
            {
                r.loaded.push((name.into(), v.into()));
            }
        } else if s.starts_with("Plugin \"") && s.ends_with("requests the following permissions:") {
            let mut wants = vec![];
            while let Some((p, what)) = l
                .peek()
                .and_then(|n| n.strip_prefix("  - "))
                .and_then(|n| n.split_once(": "))
            {
                wants.push((p.to_string(), what.to_string()));
                l.next();
            }
            r.asks.push((quoted(s).unwrap_or("").into(), wants));
        } else if let Some((_, rest)) = s.split_once(" WARN Permission denied for plugin ") {
            r.denied.push(quoted(rest).unwrap_or("").into());
        }
    }
    r
}

/// A reason in words for the person who runs the server.
fn plain(why: &str) -> String {
    let w = why
        .trim_start_matches("Wasm plugin initialization error: ")
        .to_string();
    if w.contains("different iteration of the API") || w.contains("implementation was not found") {
        return "made for another version of Pumpkin; it needs an update by its author".into();
    }
    if w.contains("magic header") {
        return "the file is damaged or not a plugin".into();
    }
    w
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Off,
    Works,
    Failed(String),
    /// wants permissions first
    Asks(String),
    /// put there after the server started
    Later,
}

fn same(a: &str, b: &str) -> bool {
    let n = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    !n(a).is_empty() && n(a) == n(b)
}

/// How each file is doing. Pumpkin reports names that the plugins give themselves, which are close to
/// the files' names but not always the same.
pub fn states(files: &[File], r: &Report) -> Vec<State> {
    let is = |f: &File, name: &str| same(&f.stem, name) || same(&f.name, name);
    let mut names: Vec<(&str, bool)> = r
        .loaded
        .iter()
        .map(|l| (l.0.as_str(), true))
        .chain(r.denied.iter().map(|d| (d.as_str(), false)))
        .collect();
    let mut v: Vec<Option<State>> = files
        .iter()
        .map(|f| {
            if !f.on {
                return Some(State::Off);
            }
            if let Some(x) = r.failed.iter().find(|x| x.0 == f.stem) {
                return Some(State::Failed(x.1.clone()));
            }
            let i = names.iter().position(|n| is(f, n.0))?;
            let (n, ok) = names.remove(i);
            Some(if ok {
                State::Works
            } else {
                State::Asks(n.into())
            })
        })
        .collect();
    // one file and one name left over belong together
    let open: Vec<usize> = (0..v.len()).filter(|i| v[*i].is_none()).collect();
    if let ([i], [(n, ok)]) = (open.as_slice(), names.as_slice()) {
        v[*i] = Some(if *ok {
            State::Works
        } else {
            State::Asks((*n).into())
        });
    }
    v.into_iter().map(|s| s.unwrap_or(State::Later)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(stem: &str, name: &str, on: bool) -> File {
        File {
            stem: stem.into(),
            on,
            name: name.into(),
            version: String::new(),
        }
    }

    #[test]
    fn pumpkins_words_about_plugins_are_understood() {
        let log = r#"16:20:00  INFO Starting Pumpkin 0.3.0 Java
16:20:00  INFO Loaded old-one (1.0)
16:20:50  INFO Starting Pumpkin 0.3.1+26.4.1-26.70 Java Minecraft (Protocol 779)
16:20:50  INFO Loaded 2 function(s)
16:20:50  INFO Loaded 26 int and 4 float embedded context provider(s)
16:20:50  WARN Plugin './plugins/demo_net.wasm' is unsigned. Unsigned plugins may come from untrusted sources.

Plugin "demo-net" (0.1.0) requests the following permissions:
  - network.dns: Allows the plugin to perform DNS resolution (resolving hostnames to IP addresses).
  - fs.read.data: Allows the plugin to read files within its own data folder.
16:20:50  WARN No interactive console to confirm permissions for plugin "demo-net"; pre-approve them with `allowed_permissions` in `[plugins.overrides."demo-net"]`
16:20:50  WARN Permission denied for plugin "demo-net", skipping loading.
16:20:50  INFO Loaded demo-plugin (0.1.0)
16:20:50 ERROR Failed to load plugin from "./plugins/older.wasm": Wasm plugin initialization error: Plugin was built against a different iteration of the API: component imports instance `wasi:io/poll@0.2.12`"#;
        let lines: Vec<String> = log.lines().map(String::from).collect();
        let r = report(&lines);
        assert_eq!(r.loaded, [("demo-plugin".into(), "0.1.0".into())]);
        assert_eq!(r.asks.len(), 1);
        assert_eq!(r.asks[0].0, "demo-net");
        assert_eq!(r.asks[0].1[1].0, "fs.read.data");
        assert_eq!(r.denied, ["demo-net"]);
        let files = [
            file("Demo_Plugin", "Demo Plugin", true),
            file("demo_net", "x", true),
            file("older", "older", true),
            file("resting", "resting", false),
            file("added", "added", true),
        ];
        let s = states(&files, &r);
        assert_eq!(s[0], State::Works);
        assert_eq!(s[1], State::Asks("demo-net".into()));
        assert!(matches!(&s[2], State::Failed(w) if w.contains("another version")));
        assert_eq!(s[3..], [State::Off, State::Later]);
        // a name nothing like the file's: only one is left, so it is that one
        assert_eq!(
            states(&[file("abc", "abc", true)], &r)[0],
            State::Later,
            "two names are open"
        );
        let one = Report {
            loaded: vec![("xyz".into(), "1".into())],
            ..Default::default()
        };
        assert_eq!(states(&[file("abc", "abc", true)], &one)[0], State::Works);
    }

    #[test]
    fn files_are_listed_and_switched() {
        let d = std::env::temp_dir().join(format!("pumpkin-files-{}", std::process::id()));
        let p = d.join("plugins");
        std::fs::create_dir_all(p.join("cache")).unwrap();
        std::fs::write(p.join("a_b.wasm"), "").unwrap();
        std::fs::write(
            p.join(".ppm.lock"),
            "version = 1\n[plugins.X1]\nid = 1\npublic_id = \"X1\"\nname = \"A B\"\nauthor = \"m\"\nversion = \"2.0\"\nfile = \"a_b.wasm\"\n",
        )
        .unwrap();
        let v = files(&d);
        assert_eq!((v.len(), v[0].name.as_str(), v[0].on), (1, "A B", true));
        switch(&d, &v[0]).unwrap();
        let v = files(&d);
        assert_eq!((v[0].version.as_str(), v[0].on), ("2.0", false));
        switch(&d, &v[0]).unwrap();
        assert!(files(&d)[0].on);
        std::fs::remove_dir_all(d).unwrap();
        assert_eq!(
            last_line("✔ ok\n✖ no such thing\n\n"),
            Some("no such thing".into())
        );
    }
}
