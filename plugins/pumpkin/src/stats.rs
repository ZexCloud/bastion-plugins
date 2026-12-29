//! How the server's process is doing, from what Linux knows about it.

use std::{collections::VecDeque, path::Path, time::Instant};

const KEEP: usize = 300;

#[derive(Default)]
pub struct Stats {
    pid: u32,
    /// share of all processors, 0 to 100
    pub cpu: VecDeque<f64>,
    /// MB
    pub memory: VecDeque<f64>,
    /// ticks of work, and when that was read
    last: Option<(u64, Instant)>,
    /// seconds
    pub uptime: u64,
    /// ticks per second and milliseconds each takes, as Pumpkin says
    pub speed: Option<(f64, f64)>,
}

/// Linux counts in hundredths of a second here, on every kind of machine Pumpkin runs on.
const HZ: f64 = 100.0;

/// Work done and time of the start, from `/proc/PID/stat`.
fn parse(stat: &str) -> Option<(u64, u64)> {
    let v: Vec<&str> = stat.rsplit(") ").next()?.split_whitespace().collect();
    let n = |i: usize| v.get(i)?.parse::<u64>().ok();
    Some((n(11)? + n(12)?, n(19)?))
}

impl Stats {
    pub fn look(&mut self, pid: Option<u32>) {
        let Some(pid) = pid else {
            *self = Self::default();
            return;
        };
        if self.pid != pid {
            *self = Self {
                pid,
                ..Default::default()
            };
        }
        let read = |f: &str| std::fs::read_to_string(f).unwrap_or_default();
        let Some((work, start)) = parse(&read(&format!("/proc/{pid}/stat"))) else {
            return;
        };
        let up: f64 = read("/proc/uptime")
            .split_whitespace()
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.0);
        self.uptime = (up - start as f64 / HZ).max(0.0) as u64;
        let now = Instant::now();
        if let Some((w, t)) = self.last {
            let secs = now.duration_since(t).as_secs_f64();
            // too soon to say
            if secs < 0.5 {
                return;
            }
            let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
            push(
                &mut self.cpu,
                work.saturating_sub(w) as f64 / HZ / secs / cores as f64 * 100.0,
            );
        }
        self.last = Some((work, now));
        let rss = read(&format!("/proc/{pid}/status"))
            .lines()
            .find_map(|l| {
                l.strip_prefix("VmRSS:")?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()
            })
            .unwrap_or(0.0);
        push(&mut self.memory, rss / 1024.0);
    }
}

fn push(v: &mut VecDeque<f64>, x: f64) {
    if v.len() == KEEP {
        v.pop_front();
    }
    v.push_back(x);
}

/// The machine's memory in MB.
pub fn total_memory() -> f64 {
    std::fs::read_to_string("/proc/meminfo")
        .unwrap_or_default()
        .lines()
        .find_map(|l| {
            l.strip_prefix("MemTotal:")?
                .split_whitespace()
                .next()?
                .parse::<f64>()
                .ok()
        })
        .map_or(0.0, |k| k / 1024.0)
}

/// "TPS: 20.0 MSPT: 0.27ms"
pub fn speed(line: &str) -> Option<(f64, f64)> {
    let r = line.strip_prefix("TPS: ")?;
    let (a, b) = r.split_once(" MSPT: ")?;
    Some((
        a.trim().parse().ok()?,
        b.trim().trim_end_matches("ms").parse().ok()?,
    ))
}

/// Bytes in a folder.
pub fn size(p: &Path) -> u64 {
    std::fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => size(&e.path()),
            _ => e.metadata().map_or(0, |m| m.len()),
        })
        .sum()
}

/// Seconds since something in a folder was written.
pub fn quiet_for(p: &Path) -> f64 {
    std::fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => quiet_for(&e.path()),
            _ => (e.metadata().and_then(|m| m.modified()).ok())
                .map_or(0.0, |t| t.elapsed().map_or(0.0, |d| d.as_secs_f64())),
        })
        .fold(f64::INFINITY, f64::min)
}

pub fn duration(s: u64) -> String {
    match (s / 86400, s / 3600 % 24, s / 60 % 60) {
        (0, 0, 0) => format!("{s} s"),
        (0, 0, m) => format!("{m} min"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, h, _) => format!("{d} d {h} h"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read() {
        assert_eq!(speed("TPS: 20.0 MSPT: 0.27ms"), Some((20.0, 0.27)));
        assert_eq!(speed("TPS: x"), None);
        let s = "7 (a) b) S 1 7 7 0 -1 4194560 1 2 3 4 250 50 0 0 20 0 9 0 777 1 2";
        assert_eq!(parse(s), Some((300, 777)));
        assert_eq!(duration(59), "59 s");
        assert_eq!(duration(8000), "2 h 13 min");
        assert_eq!(duration(90000), "1 d 1 h");
        let mut st = Stats::default();
        st.look(Some(std::process::id()));
        assert!(st.memory.back().is_some_and(|m| *m > 1.0));
        st.look(None);
        assert!(st.memory.is_empty());
    }
}
