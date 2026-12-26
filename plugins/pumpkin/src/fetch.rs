//! Getting Pumpkin from its GitHub releases. The download runs on a thread, so that the screen can
//! show how far it is.

use bastion_plugin::host;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{Receiver, channel},
};

const SERVER: &str = "Pumpkin-MC/Pumpkin";
const PPM: &str = "Pumpkin-MC/ppm";

/// A program to fetch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Release {
    /// `0.3.1` or `nightly 2026-12-26`
    pub version: String,
    /// the one Minecraft version whose players it lets in; empty = not known
    pub minecraft: String,
    pub bedrock: String,
    pub nightly: bool,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

impl Release {
    /// For the user to choose from.
    pub fn label(&self) -> String {
        let kind = if self.nightly { "" } else { "stable " };
        match self.minecraft.as_str() {
            "" => format!("{kind}{}", self.version),
            m => format!("Minecraft {m} · {kind}{}", self.version),
        }
    }
}

/// `0.3.1+26.4.1-26.70` → Pumpkin's, Minecraft Java's and Bedrock's version.
pub fn versions(tag: &str) -> Option<(String, String, String)> {
    let (p, rest) = tag.split_once('+')?;
    let (java, bedrock) = rest.split_once('-').unwrap_or((rest, ""));
    let fine = |s: &str| s.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    (!p.is_empty() && !java.is_empty() && fine(java) && fine(bedrock))
        .then(|| (p.into(), java.into(), bedrock.into()))
}

/// The file of a release that suits this processor.
fn file(v: &Value, names: &[&str]) -> Result<Release, String> {
    let assets = v["assets"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let a = names
        .iter()
        .find_map(|n| assets.iter().find(|a| a["name"] == *n))
        .ok_or("there is no program for this processor in the release")?;
    let sha256 = a["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|d| d.len() == 64)
        .ok_or("the release comes without a checksum")?;
    Ok(Release {
        version: v["tag_name"].as_str().unwrap_or("?").into(),
        url: a["browser_download_url"].as_str().unwrap_or("").into(),
        sha256: sha256.into(),
        size: a["size"].as_u64().unwrap_or(0),
        ..Default::default()
    })
}

/// `modern` = x86-64-v3.
fn server_names(arch: &str, modern: bool) -> &'static [&'static str] {
    match (arch, modern) {
        ("x86_64", true) => &["pumpkin-X64-v3-Linux", "pumpkin-X64-Linux"],
        ("x86_64", false) => &["pumpkin-X64-Linux"],
        ("aarch64", _) => &["pumpkin-ARM64-Linux"],
        _ => &[],
    }
}

/// The newest stable release for each Minecraft version, newest first. Older ones cannot be asked
/// who is playing.
fn stable(list: &Value, names: &[&str]) -> Vec<Release> {
    let mut v: Vec<Release> = vec![];
    for r in list.as_array().into_iter().flatten() {
        if r["prerelease"] != false || r["draft"] == true {
            continue;
        }
        let Some((p, java, bedrock)) = versions(r["tag_name"].as_str().unwrap_or("")) else {
            continue;
        };
        if p.starts_with("0.0.") || p.starts_with("0.1.") || p == "0.2.0" || p == "0.2.1" {
            continue;
        }
        if v.iter().any(|x| x.minecraft == java) {
            continue;
        }
        if let Ok(f) = file(r, names) {
            v.push(Release {
                version: p,
                minecraft: java,
                bedrock,
                ..f
            });
        }
    }
    v
}

fn after<'a>(text: &'a str, mark: &str) -> &'a str {
    text.split_once(mark)
        .and_then(|t| t.1.split_whitespace().next())
        .unwrap_or("")
}

fn nightly(list: &Value, names: &[&str]) -> Option<Release> {
    let r = list
        .as_array()?
        .iter()
        .find(|r| r["tag_name"] == "nightly")?;
    let body = r["body"].as_str().unwrap_or("");
    let f = file(r, names).ok()?;
    let mut n = Release {
        version: format!("nightly {}", after(body, "Generated on:")),
        nightly: true,
        ..f
    };
    // only the source says which Minecraft it is for
    let commit = after(body, "From commit:");
    if !commit.is_empty() && commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        let at = format!("https://raw.githubusercontent.com/{SERVER}/{commit}/Cargo.toml");
        if let Ok(t) = ask(&at)
            && let Some((_, java, bedrock)) = cargo_version(&t)
        {
            (n.minecraft, n.bedrock) = (java, bedrock);
        }
    }
    Some(n)
}

fn cargo_version(text: &str) -> Option<(String, String, String)> {
    let t: toml::Table = text.parse().ok()?;
    versions(
        t.get("workspace")?
            .get("package")?
            .get("version")?
            .as_str()?,
    )
}

fn ask(url: &str) -> Result<String, String> {
    let r = host::http(
        "GET",
        url,
        &[
            ("Accept", "application/vnd.github+json"),
            ("User-Agent", "bastion-plugin"),
        ],
        None,
    )?;
    match r.status {
        200 => Ok(r.body),
        403 | 429 => Err("GitHub has had enough questions from here; try again in an hour".into()),
        s => Err(format!("GitHub answered {s}; try again later")),
    }
}

/// What can be installed: newest stable, nightly, then stable ones for older Minecraft versions.
pub fn offers() -> Result<Vec<Release>, String> {
    let t = ask(&format!(
        "https://api.github.com/repos/{SERVER}/releases?per_page=30"
    ))?;
    let list: Value = serde_json::from_str(&t).map_err(|e| e.to_string())?;
    let names = server_names(std::env::consts::ARCH, modern());
    let mut v = stable(&list, names);
    if let Some(n) = nightly(&list, names) {
        v.insert(v.len().min(1), n);
    }
    if v.is_empty() {
        return Err("there is no Pumpkin for this processor".into());
    }
    Ok(v)
}

/// Pumpkin's package manager.
pub fn ppm() -> Result<Release, String> {
    let names: &[&str] = match std::env::consts::ARCH {
        "x86_64" => &["ppm-X64-Linux"],
        "aarch64" => &["ppm-ARM64-Linux"],
        _ => &[],
    };
    // on a thread, where Bastion cannot be asked
    let o = Command::new("curl")
        .args(["-q", "-fsSL", "--proto", "=https", "--max-time", "30"])
        .args(["-A", "bastion-plugin", "--url"])
        .arg(format!(
            "https://api.github.com/repos/{PPM}/releases/latest"
        ))
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    let v: Value = serde_json::from_slice(&o.stdout).map_err(|e| e.to_string())?;
    file(&v, names)
}

#[cfg(target_arch = "x86_64")]
fn modern() -> bool {
    use std::arch::is_x86_feature_detected as has;
    has!("avx2")
        && has!("bmi1")
        && has!("bmi2")
        && has!("fma")
        && has!("f16c")
        && has!("lzcnt")
        && has!("movbe")
}
#[cfg(not(target_arch = "x86_64"))]
fn modern() -> bool {
    false
}

/// A download on its way.
pub struct Fetching {
    pub release: Release,
    part: PathBuf,
    done: Receiver<Result<(), String>>,
}

impl Fetching {
    /// Ends up at `to`.
    pub fn begin(release: Release, to: &Path) -> Result<Self, String> {
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let part = to.with_extension(format!("part{}", std::process::id()));
        let (tx, done) = channel();
        let (r, p, to) = (release.clone(), part.clone(), to.to_path_buf());
        std::thread::spawn(move || {
            let res = get(&r, &p, &to);
            if res.is_err() {
                let _ = std::fs::remove_file(&p);
            }
            let _ = tx.send(res);
        });
        Ok(Self {
            release,
            part,
            done,
        })
    }

    /// 0 to 1.
    pub fn part(&self) -> f64 {
        let have = std::fs::metadata(&self.part).map_or(0, |m| m.len());
        (have as f64 / self.release.size.max(1) as f64).min(1.0)
    }

    pub fn finished(&self) -> Option<Result<(), String>> {
        self.done.try_recv().ok()
    }
}

pub fn get(r: &Release, part: &Path, to: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let o = Command::new("curl")
        .args(["-q", "-fsSL", "--proto", "=https", "--retry", "3", "-o"])
        .arg(part)
        .arg("--url")
        .arg(&r.url)
        // standard output is how a plugin talks to Bastion
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    let say = |e: std::io::Error| e.to_string();
    let mut f = std::fs::File::open(part).map_err(say)?;
    let (mut h, mut b) = (Sha256::new(), vec![0; 1 << 16]);
    loop {
        match f.read(&mut b).map_err(say)? {
            0 => break,
            n => h.update(&b[..n]),
        }
    }
    let got: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if !got.eq_ignore_ascii_case(&r.sha256) {
        return Err("the download is damaged (wrong checksum); try again".into());
    }
    std::fs::set_permissions(part, std::fs::Permissions::from_mode(0o755)).map_err(say)?;
    let cache = to.parent().ok_or("no folder")?;
    crate::lib_c::provide(part, cache, to.ends_with("pumpkin.new"))?;
    std::fs::rename(part, to).map_err(say)
}

/// Left by a dashboard that was closed during a download.
pub fn tidy(dir: &Path) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|a| a.as_secs() > 3600));
        if old && e.file_name().to_string_lossy().contains(".part") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn versions_and_files_are_found() {
        let f = |n: &str| {
            json!({"name": n, "size": 5, "browser_download_url": format!("https://x/{n}"),
                   "digest": format!("sha256:{}", "a".repeat(64))})
        };
        let r = |tag: &str, pre: bool| {
            json!({"tag_name": tag, "prerelease": pre, "body": "From commit: zz\nGenerated on: 2026-12-26 04:15 UTC",
                   "assets": [f("pumpkin-X64-Windows.exe"), f("pumpkin-X64-Linux"),
                              f("pumpkin-X64-v3-Linux"), f("pumpkin-ARM64-Linux")]})
        };
        let list = json!([
            r("nightly", true),
            r("0.3.1+26.4.1-26.70", false),
            r("0.3.0+26.4-26.70", false),
            r("0.2.3+26.3-26.60", false),
            r("0.2.2+26.3-26.60", false),
            r("0.1.0-dev+26.2-26.45", false),
        ]);
        let names = server_names("x86_64", false);
        let v = stable(&list, names);
        let l: Vec<String> = v.iter().map(Release::label).collect();
        assert_eq!(
            l,
            [
                "Minecraft 26.4.1 · stable 0.3.1",
                "Minecraft 26.4 · stable 0.3.0",
                "Minecraft 26.3 · stable 0.2.3"
            ]
        );
        assert_eq!(v[0].url, "https://x/pumpkin-X64-Linux");
        assert_eq!(v[0].bedrock, "26.70");
        assert_eq!(nightly(&list, names).unwrap().label(), "nightly 2026-12-26");
        let url = |a, m| stable(&list, server_names(a, m))[0].url.clone();
        assert_eq!(url("x86_64", true), "https://x/pumpkin-X64-v3-Linux");
        assert_eq!(url("aarch64", false), "https://x/pumpkin-ARM64-Linux");
        assert!(stable(&list, server_names("riscv64", false)).is_empty());
        let bare = json!({"assets": [{"name": "pumpkin-X64-Linux"}]});
        assert!(file(&bare, names).unwrap_err().contains("checksum"));
        let c = "[workspace.package]\nversion = \"0.3.1+26.4.1-26.70\"\n";
        assert_eq!(cargo_version(c).unwrap().1, "26.4.1");
        assert!(versions("canary").is_none());
    }
}
