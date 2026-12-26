//! Getting Pumpkin from its GitHub releases. The download runs on a thread, so that the screen can
//! show how far it is.

use bastion_plugin::host;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{Receiver, channel},
};

const LATEST: &str = "https://api.github.com/repos/Pumpkin-MC/Pumpkin/releases/latest";

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

/// The file of a release that suits a processor. `modern` = x86-64-v3.
fn pick(v: &serde_json::Value, arch: &str, modern: bool) -> Result<Release, String> {
    let names: &[&str] = match (arch, modern) {
        ("x86_64", true) => &["pumpkin-X64-v3-Linux", "pumpkin-X64-Linux"],
        ("x86_64", false) => &["pumpkin-X64-Linux"],
        ("aarch64", _) => &["pumpkin-ARM64-Linux"],
        _ => &[],
    };
    let assets = v["assets"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let a = names
        .iter()
        .find_map(|n| assets.iter().find(|a| a["name"] == *n))
        .ok_or("Pumpkin's newest release has no program for this processor")?;
    let sha256 = a["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|d| d.len() == 64)
        .ok_or("Pumpkin's newest release comes without a checksum")?;
    Ok(Release {
        version: v["tag_name"].as_str().unwrap_or("?").into(),
        url: a["browser_download_url"].as_str().unwrap_or("").into(),
        sha256: sha256.into(),
        size: a["size"].as_u64().unwrap_or(0),
    })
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

pub fn latest() -> Result<Release, String> {
    let r = host::http(
        "GET",
        LATEST,
        &[
            ("Accept", "application/vnd.github+json"),
            ("User-Agent", "bastion-plugin"),
        ],
        None,
    )?;
    if r.status != 200 {
        return Err(format!("GitHub answered {}; try again later", r.status));
    }
    let v = serde_json::from_str(&r.body).map_err(|e| e.to_string())?;
    pick(&v, std::env::consts::ARCH, modern())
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

fn get(r: &Release, part: &Path, to: &Path) -> Result<(), String> {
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
    crate::lib_c::provide(part, cache)?;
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
    fn the_right_file_is_taken() {
        let f = |n: &str| {
            json!({"name": n, "size": 5, "browser_download_url": format!("https://x/{n}"),
                   "digest": format!("sha256:{}", "a".repeat(64))})
        };
        let v = json!({"tag_name": "1", "assets": [
            f("pumpkin-X64-Windows.exe"), f("pumpkin-X64-Linux"), f("pumpkin-X64-v3-Linux"),
            f("pumpkin-ARM64-Linux")]});
        let url = |a, m| pick(&v, a, m).unwrap().url;
        assert_eq!(url("x86_64", false), "https://x/pumpkin-X64-Linux");
        assert_eq!(url("x86_64", true), "https://x/pumpkin-X64-v3-Linux");
        assert_eq!(url("aarch64", false), "https://x/pumpkin-ARM64-Linux");
        assert!(pick(&v, "riscv64", false).is_err());
        let bare = json!({"assets": [{"name": "pumpkin-X64-Linux"}]});
        assert!(
            pick(&bare, "x86_64", false)
                .unwrap_err()
                .contains("checksum")
        );
    }
}
