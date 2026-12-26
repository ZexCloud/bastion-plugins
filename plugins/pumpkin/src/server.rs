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
    pub minecraft: String,
}

pub fn status(port: u16, secret: &str) -> Result<Status, String> {
    let v = ask(port, secret, "minecraft:server/status")?;
    Ok(Status {
        players: v["players"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["name"].as_str().map(String::from))
            .collect(),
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
        assert!(configure("", &s, false).unwrap().contains("0.0.0.0:25565"));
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
