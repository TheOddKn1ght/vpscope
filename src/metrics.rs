use crate::{Result, now, publish, read_json};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::{fs, path::Path, process::Command};

#[derive(Serialize, Deserialize)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
    pub swap: u64,
    pub swap_free: u64,
}
impl Memory {
    pub fn percent(&self) -> u64 {
        self.total.saturating_sub(self.available) * 100 / self.total.max(1)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Disk {
    pub used: u64,
    pub available: u64,
    pub percent: u64,
    pub inode_percent: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Nic {
    pub rx: u64,
    pub tx: u64,
    pub rx_rate: Option<u64>,
    pub tx_rate: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Tick {
    total: u64,
    idle: u64,
    wait: u64,
    steal: u64,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Cpu {
    pub busy: u64,
    pub wait: u64,
    pub steal: u64,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Point {
    pub at: u64,
    pub cpu: Option<u64>,
    pub memory: u64,
}

#[derive(Serialize, Deserialize)]
pub struct Sample {
    pub at: u64,
    pub host: String,
    boot: String,
    pub uptime: f64,
    pub load: [f64; 3],
    pub memory: Memory,
    pub disk: Option<Disk>,
    ticks: BTreeMap<String, Tick>,
    pub cpu: BTreeMap<String, Cpu>,
    pub net: BTreeMap<String, Nic>,
    pub history: Vec<Point>,
}
impl Sample {
    pub fn cores(&self) -> usize {
        self.ticks.len().saturating_sub(1)
    }
}

fn ticks(text: &str) -> BTreeMap<String, Tick> {
    text.lines()
        .map(str::split_whitespace)
        .filter_map(|mut row| {
            let name = row.next()?;
            let suffix = name.strip_prefix("cpu")?;
            if !suffix.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            // Guest and guest_nice are already included in user and nice.
            let v: Vec<u64> = row
                .take(8)
                .map(str::parse)
                .collect::<std::result::Result<_, _>>()
                .ok()?;
            Some((
                name.to_owned(),
                Tick {
                    total: v.iter().sum(),
                    idle: *v.get(3)?,
                    wait: *v.get(4).unwrap_or(&0),
                    steal: *v.get(7).unwrap_or(&0),
                },
            ))
        })
        .collect()
}

fn cpu_delta(cur: Tick, old: Tick) -> Option<Cpu> {
    let total = cur.total.checked_sub(old.total)?;
    if total == 0 {
        return None;
    }
    let idle = cur.idle.checked_sub(old.idle)?;
    let wait = cur.wait.saturating_sub(old.wait);
    let steal = cur.steal.saturating_sub(old.steal);
    let pct = |n: u64| (n.saturating_mul(100) / total).min(100);
    Some(Cpu {
        busy: pct(total.saturating_sub(idle + wait + steal)),
        wait: pct(wait),
        steal: pct(steal),
    })
}

fn memory(text: &str) -> Option<Memory> {
    let values: BTreeMap<_, _> = text
        .lines()
        .filter_map(|line| {
            let (key, val) = line.split_once(':')?;
            Some((
                key,
                val.split_whitespace().next()?.parse::<u64>().ok()? * 1024,
            ))
        })
        .collect();
    Some(Memory {
        total: *values.get("MemTotal")?,
        available: *values.get("MemAvailable")?,
        swap: *values.get("SwapTotal")?,
        swap_free: *values.get("SwapFree")?,
    })
}

fn devices(text: &str) -> BTreeMap<String, Nic> {
    text.lines()
        .filter_map(|line| {
            let (name, data) = line.rsplit_once(':')?;
            let name = name.trim();
            if name == "lo" {
                return None;
            }
            let mut cols = data.split_whitespace();
            let rx = cols.next()?.parse().ok()?;
            let tx = cols.nth(7)?.parse().ok()?;
            Some((
                name.to_owned(),
                Nic {
                    rx,
                    tx,
                    rx_rate: None,
                    tx_rate: None,
                },
            ))
        })
        .collect()
}

fn disk_row(flag: &str) -> Option<(u64, u64, u64)> {
    let out = Command::new("df")
        .args([flag, "/"])
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = std::str::from_utf8(&out.stdout).ok()?;
    let mut cols = text.lines().last()?.split_whitespace().rev();
    if cols.next()? != "/" {
        return None;
    }
    let percent = cols.next()?.strip_suffix('%')?.parse().ok()?;
    let available = cols.next()?.parse().ok()?;
    let used = cols.next()?.parse().ok()?;
    Some((used, available, percent))
}

pub fn collect(dir: &Path) -> Result<()> {
    let path = dir.join("host.json");
    let at = now();
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let uptime = fs::read_to_string("/proc/uptime")?
        .split_whitespace()
        .next()
        .ok_or("missing uptime")?
        .parse::<f64>()?;
    let old = read_json::<Sample>(&path)
        .ok()
        .filter(|s| s.boot == boot && uptime > s.uptime);
    let recent = old.as_ref().filter(|s| uptime - s.uptime < 150.0);
    let ticks = ticks(&fs::read_to_string("/proc/stat")?);
    if !ticks.contains_key("cpu") {
        return Err("missing CPU counters".into());
    }
    let cpu: BTreeMap<_, _> = ticks
        .iter()
        .filter_map(|(name, &tick)| {
            Some((name.clone(), cpu_delta(tick, *recent?.ticks.get(name)?)?))
        })
        .collect();
    let memory = memory(&fs::read_to_string("/proc/meminfo")?).ok_or("missing memory counters")?;
    let mut net = devices(&fs::read_to_string("/proc/net/dev")?);
    if let Some(s) = recent {
        let elapsed = uptime - s.uptime;
        for (name, dev) in &mut net {
            if let Some(last) = s.net.get(name) {
                let rate = |n: u64, p| n.checked_sub(p).map(|d| (d as f64 / elapsed) as u64);
                dev.rx_rate = rate(dev.rx, last.rx);
                dev.tx_rate = rate(dev.tx, last.tx);
            }
        }
    }
    let load_text = fs::read_to_string("/proc/loadavg")?;
    let mut load = load_text.split_whitespace();
    let mut load_value =
        || -> Result<f64> { Ok(load.next().ok_or("missing load average")?.parse()?) };
    let load = [load_value()?, load_value()?, load_value()?];
    let disk = disk_row("-Pk").map(|(used, available, percent)| Disk {
        used: used * 1024,
        available: available * 1024,
        percent,
        inode_percent: disk_row("-Pi").map(|row| row.2),
    });
    let mut history = old.map(|s| s.history).unwrap_or_default();
    history.retain(|p| p.at <= at && at - p.at <= 1800);
    if history.len() >= 60 {
        history.drain(..history.len() - 59);
    }
    history.push(Point {
        at,
        cpu: cpu.get("cpu").map(|c| c.busy),
        memory: memory.percent(),
    });
    let host = fs::read_to_string("/proc/sys/kernel/hostname")?
        .trim()
        .to_owned();
    publish(
        &path,
        &Sample {
            at,
            host,
            boot,
            uptime,
            load,
            memory,
            disk,
            ticks,
            cpu,
            net,
            history,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guest_is_counted_once_and_steal_is_separate() {
        let start = ticks("cpu  10 5 5 60 10 0 0 10 10 0")["cpu"];
        let end = ticks("cpu  30 10 20 90 20 0 0 30 20 1")["cpu"];
        let c = cpu_delta(end, start).unwrap();
        assert_eq!((c.busy, c.wait, c.steal), (40, 10, 20));
        assert!(cpu_delta(start, end).is_none());
    }
    #[test]
    fn host_interfaces_keep_separate_counters() {
        let n = devices(" lo: 1 0 0 0 0 0 0 0 2\n eth0: 123 0 0 0 0 0 0 0 456");
        assert_eq!(n.len(), 1);
        assert_eq!((n["eth0"].rx, n["eth0"].tx), (123, 456));
    }
}
