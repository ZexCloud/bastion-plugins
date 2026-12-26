//! Pumpkin's builds want a newer C library (glibc) than most servers have. Where it is too old, the
//! one from Debian is put next to Pumpkin, for Pumpkin alone: nothing on the system changes.

use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Debian's archive of everything it ever released: these addresses stay.
const FROM: &str = "https://snapshot.debian.org/file/";

struct Library {
    /// address and SHA-256 of its packages
    packages: [(&'static str, &'static str); 2],
    /// in the packages: the program that starts others, and the folder with the libraries
    loader: &'static str,
    folder: &'static str,
}

fn library(arch: &str) -> Option<Library> {
    Some(match arch {
        "x86_64" => Library {
            packages: [
                (
                    "a4073da1021b237291f91513e2ad724626cc6859/libc6_2.44-7_amd64.deb",
                    "cc840db481ca03b3f9f124e099248c39ffc77355b81fffc194f9a8333badc0a0",
                ),
                (
                    "640b6efdeb39441900aef61bd221d74d7bb9b066/libgcc-s1_17-20261212-2_amd64.deb",
                    "031a54f505f99a0e28f7127abd30aa026c52f83a80a714e181d49d204a9f1a62",
                ),
            ],
            loader: "usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2",
            folder: "usr/lib/x86_64-linux-gnu",
        },
        "aarch64" => Library {
            packages: [
                (
                    "8a41e5c3d0e8bb2a28f888265ab71966fc92f71d/libc6_2.44-7_arm64.deb",
                    "279deca7663df1440c912fef0d6745434ef9f2d2bb91b3e494f801f5e68e40ed",
                ),
                (
                    "edb302bf214d323454d13626a98045af14b7e9c3/libgcc-s1_17-20261212-2_arm64.deb",
                    "22cd99f3e36f8b62bd7654c174154563886b62f83acdae16bb1a614e64f8927c",
                ),
            ],
            loader: "usr/lib/ld-linux-aarch64.so.1",
            folder: "usr/lib/aarch64-linux-gnu",
        },
        _ => return None,
    })
}

/// The words in front of the program: none, or the loader and where the libraries are.
fn with(lib: &Path) -> Vec<String> {
    match library(std::env::consts::ARCH) {
        Some(l) if lib.join(l.loader).is_file() => vec![
            lib.join(l.loader).display().to_string(),
            "--library-path".into(),
            lib.join(l.folder).display().to_string(),
        ],
        _ => vec![],
    }
}

/// The script that starts Pumpkin; it runs in the plugin's folder `data`.
pub fn script(data: &Path) -> String {
    let mut w = vec![];
    if let Some(l) = library(std::env::consts::ARCH)
        && data.join("cache/lib").join(l.loader).is_file()
    {
        // from the folder on, so that no name in the full path can confuse the shell
        w.push(format!("./cache/lib/{}", l.loader));
        w.push("--library-path".into());
        w.push(format!("./cache/lib/{}", l.folder));
    }
    w.push("./cache/pumpkin".into());
    format!("#!/bin/sh\nexec {}\n", w.join(" "))
}

enum Trial {
    Fine,
    OldLibrary,
    No(String),
}

/// Does it start at all? Only shows its help.
fn trial(program: &Path, front: &[String], dir: &Path) -> Trial {
    let mut c = match front.split_first() {
        Some((loader, rest)) => {
            let mut c = Command::new(loader);
            c.args(rest).arg(program);
            c
        }
        None => Command::new(program),
    };
    let errors = dir.join("trial");
    let mut run = || -> std::io::Result<Option<std::process::ExitStatus>> {
        let mut child = c
            .arg("--help")
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&errors)?)
            .spawn()?;
        let end = Instant::now() + Duration::from_secs(30);
        while Instant::now() < end {
            if let Some(s) = child.try_wait()? {
                return Ok(Some(s));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        // it does something, so it starts
        let _ = child.kill();
        let _ = child.wait();
        Ok(None)
    };
    let r = run();
    let said = std::fs::read(&errors).unwrap_or_default();
    let said = String::from_utf8_lossy(&said).into_owned();
    let _ = std::fs::remove_file(&errors);
    judge(r, &said)
}

fn judge(r: std::io::Result<Option<std::process::ExitStatus>>, said: &str) -> Trial {
    match r {
        Ok(None) => Trial::Fine,
        Ok(Some(s)) if s.success() => Trial::Fine,
        _ if said.contains("GLIBC_") => Trial::OldLibrary,
        // there is no loader of this kind at all, as on Alpine
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Trial::OldLibrary,
        Err(e) => Trial::No(e.to_string()),
        Ok(Some(s)) => Trial::No(format!("{s} {}", said.lines().next().unwrap_or(""))),
    }
}

/// See that `program` can run here, and fetch the library if that is what is missing.
pub fn provide(program: &Path, cache: &Path) -> Result<(), String> {
    let lib = cache.join("lib");
    match trial(program, &[], cache) {
        Trial::Fine => {
            let _ = std::fs::remove_dir_all(&lib);
            return Ok(());
        }
        Trial::No(e) => return Err(format!("Pumpkin does not run on this machine: {e}")),
        Trial::OldLibrary => {}
    }
    // perhaps the one from last time is enough
    if !with(&lib).is_empty() && matches!(trial(program, &with(&lib), cache), Trial::Fine) {
        return Ok(());
    }
    fetch(&lib)?;
    match trial(program, &with(&lib), cache) {
        Trial::Fine => Ok(()),
        Trial::OldLibrary => {
            Err("this Pumpkin needs a newer system than the plugin knows; look for an update of the plugin (F7, u)".into())
        }
        Trial::No(e) => Err(format!("Pumpkin does not run on this machine: {e}")),
    }
}

fn fetch(lib: &Path) -> Result<(), String> {
    let l = library(std::env::consts::ARCH).ok_or("there is no Pumpkin for this processor")?;
    let new = lib.with_extension("new");
    let _ = std::fs::remove_dir_all(&new);
    std::fs::create_dir_all(&new).map_err(|e| e.to_string())?;
    for (n, (at, sum)) in l.packages.iter().enumerate() {
        let deb = new.join(format!("{n}.deb"));
        run(Command::new("curl")
            .args(["-q", "-fsSL", "--proto", "=https", "--retry", "3", "-o"])
            .arg(&deb)
            .arg("--url")
            .arg(format!("{FROM}{at}")))?;
        let bytes = std::fs::read(&deb).map_err(|e| e.to_string())?;
        let got: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if got != *sum {
            return Err("a library from Debian is damaged (wrong checksum); try again".into());
        }
        // tar needs xz, which small systems may not have; dpkg does without
        if run(Command::new("dpkg-deb").arg("-x").arg(&deb).arg(&new)).is_err() {
            let (name, data) = member(&bytes, "data.tar").ok_or("unreadable Debian package")?;
            let t = new.join(name);
            std::fs::write(&t, data).map_err(|e| e.to_string())?;
            run(Command::new("tar").arg("-xf").arg(&t).arg("-C").arg(&new))
                .map_err(|e| format!("{e} (is xz installed?)"))?;
            let _ = std::fs::remove_file(t);
        }
        let _ = std::fs::remove_file(deb);
    }
    let _ = std::fs::remove_dir_all(lib);
    std::fs::rename(&new, lib).map_err(|e| e.to_string())
}

fn run(c: &mut Command) -> Result<(), String> {
    let name = PathBuf::from(c.get_program()).display().to_string();
    let o = c
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{name}: {e}"))?;
    if !o.status.success() {
        let e = String::from_utf8_lossy(&o.stderr);
        return Err(format!("{name}: {}", e.trim()));
    }
    Ok(())
}

/// A file in a Debian package, which is an `ar` archive.
fn member<'a>(b: &'a [u8], begins: &str) -> Option<(String, &'a [u8])> {
    let mut rest = b.strip_prefix(b"!<arch>\n")?;
    while rest.len() >= 60 {
        let name = std::str::from_utf8(&rest[..16]).ok()?;
        let name = name.trim().trim_end_matches('/').to_string();
        let size: usize = std::str::from_utf8(&rest[48..58])
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let data = rest.get(60..60usize.checked_add(size)?)?;
        if name.starts_with(begins) && !name.contains('/') {
            return Some((name, data));
        }
        rest = rest.get(60 + size + size % 2..)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_are_opened() {
        let part = |n: &str, d: &str| format!("{n:<16}{:<32}{:<10}`\n{d}", "0", d.len());
        let ar = format!(
            "!<arch>\n{}\n{}",
            part("debian-binary", "2.0"),
            part("data.tar.xz", "hello")
        );
        let (n, d) = member(ar.as_bytes(), "data.tar").unwrap();
        assert_eq!((n.as_str(), d), ("data.tar.xz", &b"hello"[..]));
        assert!(member(b"!<arch>\nshort", "data").is_none());
        assert!(member(&ar.as_bytes()[..ar.len() - 1], "data").is_none());
        assert!(member(b"", "x").is_none());
    }

    #[test]
    fn an_old_library_is_recognised() {
        use std::os::unix::process::ExitStatusExt;
        let s = |n| Ok(Some(std::process::ExitStatus::from_raw(n)));
        let e = "./p: /lib/libm.so.6: version `GLIBC_2.43' not found (required by ./p)";
        assert!(matches!(judge(s(256), e), Trial::OldLibrary));
        assert!(matches!(judge(s(0), ""), Trial::Fine));
        // an illegal instruction: another library would not help
        assert!(matches!(judge(s(4), ""), Trial::No(_)));
        let gone = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert!(matches!(judge(Err(gone), ""), Trial::OldLibrary));
        assert!(script(Path::new("/nowhere")).ends_with("exec ./cache/pumpkin\n"));
    }

    /// Needs the internet: `cargo test -- --ignored`
    #[test]
    #[ignore]
    fn the_library_is_fetched_and_runs_programs() {
        let d = std::env::temp_dir().join(format!("pumpkin-lib-{}", std::process::id()));
        std::fs::create_dir_all(d.join("cache")).unwrap();
        fetch(&d.join("cache/lib")).unwrap();
        let w = with(&d.join("cache/lib"));
        assert_eq!(w.len(), 3);
        let r = trial(Path::new("/bin/ls"), &w, &d);
        assert!(matches!(r, Trial::Fine));
        // and the script is one the shell understands
        std::fs::copy("/bin/ls", d.join("cache/pumpkin")).unwrap();
        std::fs::write(d.join("cache/start"), script(&d)).unwrap();
        let o = Command::new("sh")
            .arg("cache/start")
            .current_dir(&d)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&d);
        assert!(
            String::from_utf8_lossy(&o.stdout).contains("cache"),
            "{o:?}"
        );
    }
}
