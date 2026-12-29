//! Pumpkin's settings file, the people it knows, and asking the running server who is there.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    net::{SocketAddr, TcpStream},
    path::Path,
    time::Duration,
};
use toml::{Table, Value as Toml};
use tungstenite::{Message, client::IntoClientRequest};

/// What the user chose, kept by Bastion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Setup {
    pub motd: String,
    /// everybody may join, not only the people on the list
    pub everyone: bool,
    pub mode: String,
    pub difficulty: String,
    pub max: u32,
    pub view: u8,
    pub port: u16,
    pub internet: bool,
    pub bedrock: bool,
    pub telemetry: bool,
    pub seed: String,
    /// for the connection to the server on this machine
    pub ask_port: u16,
    pub secret: String,
    /// of the program that was fetched
    pub version: String,
    /// the Minecraft version it is made for
    pub minecraft: String,
    pub bedrock_version: String,
    pub nightly: bool,
    /// chosen for its Minecraft version, although there was a newer one
    pub pinned: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            motd: "A Minecraft server".into(),
            everyone: false,
            mode: "Survival".into(),
            difficulty: "Normal".into(),
            max: 20,
            view: 10,
            port: 25565,
            internet: true,
            bedrock: false,
            telemetry: false,
            seed: String::new(),
            ask_port: 0,
            secret: String::new(),
            version: String::new(),
            minecraft: String::new(),
            bedrock_version: String::new(),
            nightly: false,
            pinned: false,
        }
    }
}

impl Setup {
    /// Settings from before 0.2.0 of this plugin have everything in the version.
    pub fn fill_in(&mut self) {
        if let Some((p, java, bedrock)) = crate::fetch::versions(&self.version) {
            (self.version, self.minecraft, self.bedrock_version) = (p, java, bedrock);
        }
    }

    pub fn version_words(&self) -> String {
        if self.nightly || self.version.is_empty() {
            self.version.clone()
        } else {
            format!("{} stable", self.version)
        }
    }
}

pub const BEDROCK: u16 = 19132;

fn at<'a>(t: &'a mut Table, path: &[&str]) -> &'a mut Table {
    path.iter().fold(t, |t, k| {
        let v = t.entry(*k).or_insert_with(|| Toml::Table(Table::new()));
        if !v.is_table() {
            *v = Toml::Table(Table::new());
        }
        v.as_table_mut().expect("just made")
    })
}

/// Put the choices into `pumpkin.toml` and leave everything else in it alone. Pumpkin fills in what
/// is missing.
pub fn configure(old: &str, s: &Setup, v6: bool) -> Result<String, String> {
    let mut t: Table = old
        .parse()
        .map_err(|e| format!("pumpkin.toml has a mistake: {e}"))?;
    if !s.seed.is_empty() {
        t.insert("seed".into(), s.seed.clone().into());
    }
    t.insert("default_gamemode".into(), s.mode.clone().into());
    t.insert("default_difficulty".into(), s.difficulty.clone().into());
    t.insert("white_list".into(), (!s.everyone).into());
    t.insert("enforce_whitelist".into(), (!s.everyone).into());
    for edition in ["java", "bedrock"] {
        let e = at(&mut t, &["networking", edition]);
        e.insert("motd".into(), s.motd.clone().into());
        e.insert("max_players".into(), i64::from(s.max).into());
        e.insert("view_distance".into(), i64::from(s.view).into());
        e.insert(
            "simulation_distance".into(),
            i64::from(s.view.min(10)).into(),
        );
    }
    let any = if v6 { "[::]" } else { "0.0.0.0" };
    let java = at(&mut t, &["networking", "java"]);
    java.insert("address".into(), format!("{any}:{}", s.port).into());
    at(&mut t, &["networking", "bedrock"]).insert("enabled".into(), s.bedrock.into());
    let m = at(&mut t, &["networking", "management"]);
    m.insert("enabled".into(), true.into());
    m.insert("address".into(), format!("127.0.0.1:{}", s.ask_port).into());
    m.insert("secret".into(), s.secret.clone().into());
    at(&mut t, &["telemetry"]).insert("enabled".into(), s.telemetry.into());
    // Bastion looks for updates itself
    at(&mut t, &["update_checker"]).insert("enabled".into(), false.into());
    toml::to_string(&t).map_err(|e| e.to_string())
}

/// What the user decided about a plugin's permissions, by the name it gives itself.
pub fn allow(text: &str, plugin: &str, yes: &[String], no: &[String]) -> Result<String, String> {
    let mut t: Table = text
        .parse()
        .map_err(|e| format!("pumpkin.toml has a mistake: {e}"))?;
    let o = at(&mut t, &["plugins", "overrides", plugin]);
    let list = |v: &[String]| Toml::Array(v.iter().map(|s| s.clone().into()).collect());
    o.insert("allowed_permissions".into(), list(yes));
    o.insert("blocked_permissions".into(), list(no));
    toml::to_string(&t).map_err(|e| e.to_string())
}

/// 40 letters and digits.
pub fn secret() -> Result<String, String> {
    use std::io::Read;
    let mut out = String::new();
    let mut f = std::fs::File::open("/dev/urandom").map_err(|e| e.to_string())?;
    while out.len() < 40 {
        let mut b = [0u8; 64];
        f.read_exact(&mut b).map_err(|e| e.to_string())?;
        out.extend(
            b.iter()
                .map(|b| *b as char)
                .filter(char::is_ascii_alphanumeric),
        );
    }
    out.truncate(40);
    Ok(out)
}

/// Who is on the server, and its Minecraft version.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub players: Vec<String>,
    /// can be more than there are names
    pub count: usize,
    /// `26.4.1`, or `1.7.2-26.2` where all of these can join
    pub minecraft: String,
}

fn names(v: &Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["name"].as_str().map(String::from))
        .collect()
}

pub fn status(s: &Setup) -> Result<Status, String> {
    let Ok(v) = ask(s.ask_port, &s.secret, "minecraft:server/status") else {
        // Pumpkin before 0.2.1 cannot be asked that way
        return listed(s.port);
    };
    let players = names(&v["players"]);
    Ok(Status {
        count: players.len(),
        players,
        minecraft: v["version"]["name"].as_str().unwrap_or("").into(),
    })
}

/// Ask like the game does for its list of servers. That gives a dozen names at most.
fn listed(port: u16) -> Result<Status, String> {
    use std::io::{Read, Write};
    let e = |e: std::io::Error| e.to_string();
    let wait = Duration::from_secs(2);
    let to = SocketAddr::from(([127, 0, 0, 1], port));
    let mut s = TcpStream::connect_timeout(&to, wait).map_err(e)?;
    s.set_read_timeout(Some(wait)).map_err(e)?;
    s.set_write_timeout(Some(wait)).map_err(e)?;
    // packet 0: protocol 0, the address, the port, "I want to know the status"; then the question
    let mut hello = vec![0, 0, 9];
    hello.extend(b"127.0.0.1");
    hello.extend(port.to_be_bytes());
    hello.push(1);
    let mut out = vec![hello.len() as u8];
    out.extend(hello);
    out.extend([1, 0]);
    s.write_all(&out).map_err(e)?;
    let mut number = || -> Result<usize, String> {
        let mut n = 0;
        for i in 0..5 {
            let mut b = [0];
            s.read_exact(&mut b).map_err(e)?;
            n |= usize::from(b[0] & 0x7f) << (7 * i);
            if b[0] & 0x80 == 0 {
                return Ok(n);
            }
        }
        Err("not a Minecraft server".into())
    };
    let (_, id, n) = (number()?, number()?, number()?);
    if id != 0 || n > 1 << 20 {
        return Err("not a Minecraft server".into());
    }
    let mut b = vec![0; n];
    s.read_exact(&mut b).map_err(e)?;
    let v: Value = serde_json::from_slice(&b).map_err(|e| e.to_string())?;
    Ok(Status {
        players: names(&v["players"]["sample"]),
        count: v["players"]["online"].as_u64().unwrap_or(0) as usize,
        minecraft: v["version"]["name"].as_str().unwrap_or("").into(),
    })
}

fn ask(port: u16, secret: &str, method: &str) -> Result<Value, String> {
    let e = |e: &dyn std::fmt::Display| e.to_string();
    let wait = Duration::from_secs(2);
    let to = SocketAddr::from(([127, 0, 0, 1], port));
    let s = TcpStream::connect_timeout(&to, wait).map_err(|x| e(&x))?;
    s.set_read_timeout(Some(wait)).map_err(|x| e(&x))?;
    s.set_write_timeout(Some(wait)).map_err(|x| e(&x))?;
    let mut r = format!("ws://127.0.0.1:{port}/")
        .into_client_request()
        .map_err(|x| e(&x))?;
    let key = format!("Bearer {secret}")
        .parse()
        .map_err(|_| "bad secret")?;
    r.headers_mut().insert("authorization", key);
    let (mut ws, _) = tungstenite::client(r, s).map_err(|x| e(&x))?;
    let q = json!({"jsonrpc": "2.0", "id": 1, "method": method});
    ws.send(Message::text(q.to_string())).map_err(|x| e(&x))?;
    // news about players may come in between
    for _ in 0..50 {
        if let Message::Text(t) = ws.read().map_err(|x| e(&x))? {
            let v: Value = serde_json::from_str(&t).map_err(|x| e(&x))?;
            if v["id"] == 1 {
                let _ = ws.close(None);
                return match v.get("result") {
                    Some(r) => Ok(r.clone()),
                    None => Err(v["error"].to_string()),
                };
            }
        }
    }
    Err("no answer".into())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Person {
    pub name: String,
    pub online: bool,
    pub listed: bool,
    pub operator: bool,
    pub banned: bool,
}

/// Everybody the server knows, those who are there first.
pub fn people(data: &Path, online: &[String]) -> Vec<Person> {
    let file = |n: &str| -> Vec<String> {
        std::fs::read_to_string(data.join("data").join(n))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| {
                Some(
                    v.as_array()?
                        .iter()
                        .filter_map(|p| p["name"].as_str().map(String::from))
                        .collect(),
                )
            })
            .unwrap_or_default()
    };
    let mut v: Vec<Person> = vec![];
    let mut put = |names: &[String], set: fn(&mut Person)| {
        for n in names {
            let i = v.iter().position(|p| p.name.eq_ignore_ascii_case(n));
            let i = i.unwrap_or_else(|| {
                v.push(Person {
                    name: n.clone(),
                    ..Default::default()
                });
                v.len() - 1
            });
            set(&mut v[i]);
        }
    };
    put(online, |p| p.online = true);
    put(&file("whitelist.json"), |p| p.listed = true);
    put(&file("ops.json"), |p| p.operator = true);
    put(&file("banned-players.json"), |p| p.banned = true);
    v.sort_by_key(|p| (!p.online, p.banned, p.name.to_lowercase()));
    v
}

/// A Minecraft name; it becomes part of a command.
pub fn valid_name(s: &str) -> bool {
    (3..=16).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_go_into_the_file_and_the_rest_stays() {
        let s = Setup {
            ask_port: 5,
            secret: "k".into(),
            ..Default::default()
        };
        let old = "tps = 20.0\nwhite_list = false\n[networking.java]\nonline_mode = true\nmotd = \"x\"\n[pvp]\nenabled = false\n";
        let new = configure(old, &s, true).unwrap();
        let t: Table = new.parse().unwrap();
        let java = &t["networking"]["java"];
        assert_eq!(java["motd"].as_str(), Some("A Minecraft server"));
        assert_eq!(java["online_mode"].as_bool(), Some(true));
        assert_eq!(java["address"].as_str(), Some("[::]:25565"));
        assert_eq!(t["white_list"].as_bool(), Some(true));
        assert_eq!(t["pvp"]["enabled"].as_bool(), Some(false));
        let m = &t["networking"]["management"];
        assert_eq!(m["address"].as_str(), Some("127.0.0.1:5"));
        assert_eq!(configure(&new, &s, true).unwrap(), new);
        assert!(configure("a = ", &s, true).is_err());
        let a = allow(&new, "x-y", &["net".into()], &[]).unwrap();
        let t: Table = a.parse().unwrap();
        let o = &t["plugins"]["overrides"]["x-y"];
        assert_eq!(o["allowed_permissions"][0].as_str(), Some("net"));
        assert_eq!(t["pvp"]["enabled"].as_bool(), Some(false));
        assert!(configure("", &s, false).unwrap().contains("0.0.0.0:25565"));
    }

    #[test]
    fn settings_from_the_first_version_are_understood() {
        let old = r#"{"motd":"x","port":25570,"version":"0.3.1+26.4.1-26.70"}"#;
        let mut s: Setup = serde_json::from_str(old).unwrap();
        s.fill_in();
        assert_eq!(
            (s.version.as_str(), s.minecraft.as_str(), s.port),
            ("0.3.1", "26.4.1", 25570)
        );
        assert_eq!(s.version_words(), "0.3.1 stable");
        let again = s.clone();
        s.fill_in();
        assert_eq!(s, again);
    }

    #[test]
    fn an_old_server_is_asked_like_the_game_does() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut b = [0; 18];
            c.read_exact(&mut b).unwrap();
            let pad = "x".repeat(200);
            let j = format!(
                r#"{{"version":{{"name":"1.7.2-26.2"}},"players":{{"online":13,"sample":[{{"name":"jeb_"}}]}},"description":"{pad}"}}"#
            );
            let two = |n: usize| [(n & 0x7f) as u8 | 0x80, (n >> 7) as u8];
            let mut o = two(j.len() + 3).to_vec();
            o.push(0);
            o.extend(two(j.len()));
            o.extend(j.bytes());
            c.write_all(&o).unwrap();
            b
        });
        let s = listed(port).unwrap();
        assert_eq!((s.players, s.count), (vec!["jeb_".to_string()], 13));
        assert_eq!(s.minecraft, "1.7.2-26.2");
        let b = t.join().unwrap();
        assert_eq!((b[0], b[15], b[16], b[17]), (15, 1, 1, 0));
    }

    #[test]
    fn names_cannot_carry_commands() {
        assert!(valid_name("jeb_"));
        for bad in [
            "",
            "ab",
            "a b c",
            "x\nstop",
            "waytoolongforminecraft",
            "name;",
        ] {
            assert!(!valid_name(bad), "{bad}");
        }
        let s = secret().unwrap();
        assert!(s.len() == 40 && s != secret().unwrap());
    }
}
