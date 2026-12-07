use crate::{
    REV,
    metrics::{Nic, Sample},
    now, read_json,
    security::Security,
};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::Path;

pub const PAGES: [&str; 8] = [
    "home", "compute", "storage", "ssh", "jails", "release", "confirm", "apply",
];

fn escape(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
        .take(80)
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn bytes(n: u64) -> String {
    let mut x = n as f64;
    let mut unit = "B";
    for next in ["KiB", "MiB", "GiB", "TiB", "PiB"] {
        if x < 1024.0 {
            break;
        }
        x /= 1024.0;
        unit = next;
    }
    format!("{x:.1} {unit}")
}
fn age(s: u64) -> String {
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h {}m", s / 3600, s % 3600 / 60),
        _ => format!("{}d {}h", s / 86400, s % 86400 / 3600),
    }
}
fn stamp(at: u64, limit: u64) -> String {
    let elapsed = now().saturating_sub(at);
    format!(
        "{} · {} ago",
        if elapsed > limit {
            "⚠ Stale sample"
        } else {
            "◷ Sample"
        },
        age(elapsed)
    )
}
fn meter(p: u64) -> String {
    let fill = (p.min(100) as usize + 5) / 10;
    format!(
        "<code>{}{} {:>3}%</code>",
        "▰".repeat(fill),
        "▱".repeat(10 - fill),
        p
    )
}
fn spark(values: impl Iterator<Item = Option<u64>>) -> String {
    const LEVEL: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    values
        .map(|v| v.map_or('·', |v| LEVEL[(v.min(100) * 7 / 100) as usize]))
        .collect()
}
fn button(label: &str, data: &str) -> Value {
    json!({"text":label,"callback_data":data})
}
pub fn keyboard(page: &str) -> Value {
    let mut rows = vec![
        vec![
            button("◈ Overview", "home"),
            button("▦ Compute", "compute"),
            button("⇅ I/O", "storage"),
        ],
        vec![
            button("⚿ SSH", "ssh"),
            button("⛨ Fail2ban", "jails"),
            button("↑ Release", "release"),
        ],
    ];
    rows.push(match page {
        "confirm" => vec![
            button("Update from main", "apply"),
            button("Cancel", "release"),
        ],
        "release" | "apply" => vec![
            button("↻ Refresh", "release"),
            button("Check for update…", "confirm"),
        ],
        _ => vec![button("↻ Refresh", page)],
    });
    json!({"inline_keyboard":rows})
}
fn head(icon: &str, title: &str) -> String {
    format!("{icon} <b>{title}</b>\n")
}

fn host_page(page: &str, s: &Sample) -> String {
    let cpu = s.cpu.get("cpu");
    let mut out = match page {
        "compute" => head("▦", "Compute"),
        "storage" => head("⇅", "Disk &amp; network"),
        _ => head("◈", "VPScope"),
    };
    writeln!(
        out,
        "<code>{}</code> · {} vCPU · up {}\n",
        escape(&s.host),
        s.cores(),
        age(s.uptime as u64)
    )
    .unwrap();
    let mem = &s.memory;
    if page != "storage" {
        let busy = cpu
            .map(|c| meter(c.busy))
            .unwrap_or_else(|| "sampling…".into());
        writeln!(out, "CPU   {busy}\nRAM   {}", meter(mem.percent())).unwrap();
        writeln!(
            out,
            "{} of {} RAM in use",
            bytes(mem.total.saturating_sub(mem.available)),
            bytes(mem.total)
        )
        .unwrap();
        writeln!(
            out,
            "Load  <code>{:.2}  {:.2}  {:.2}</code>  ·  1/5/15m",
            s.load[0], s.load[1], s.load[2]
        )
        .unwrap();
        if page == "compute" {
            if let Some(c) = cpu {
                writeln!(out, "I/O wait {}% · hypervisor steal {}%", c.wait, c.steal).unwrap();
            }
            let mut cores: Vec<_> = s.cpu.iter().filter(|(k, _)| k.as_str() != "cpu").collect();
            cores.sort_by_key(|(_, c)| std::cmp::Reverse(c.busy));
            if !cores.is_empty() {
                let list = cores
                    .iter()
                    .take(6)
                    .map(|(name, c)| format!("{name} {}%", c.busy))
                    .collect::<Vec<_>>()
                    .join(" · ");
                writeln!(out, "Busiest cores  <code>{list}</code>").unwrap();
            }
            writeln!(
                out,
                "Available {} · swap {} / {}",
                bytes(mem.available),
                bytes(mem.swap.saturating_sub(mem.swap_free)),
                bytes(mem.swap)
            )
            .unwrap();
        }
        let history = &s.history[s.history.len().saturating_sub(32)..];
        if let Some(first) = history.first().filter(|_| history.len() >= 2) {
            writeln!(
                out,
                "\n<b>Trend · last {}</b>\nCPU  <code>{}</code>\nRAM  <code>{}</code>",
                age(s.at.saturating_sub(first.at)),
                spark(history.iter().map(|p| p.cpu)),
                spark(history.iter().map(|p| Some(p.memory)))
            )
            .unwrap();
        }
    }
    if page != "compute" {
        if let Some(d) = &s.disk {
            writeln!(
                out,
                "\n<b>Root filesystem</b>\nDisk   {}\n{} used · {} available",
                meter(d.percent),
                bytes(d.used),
                bytes(d.available)
            )
            .unwrap();
            if page == "storage"
                && let Some(p) = d.inode_percent
            {
                writeln!(out, "Inodes used  {p}%").unwrap();
            }
        } else {
            out.push_str("\nRoot filesystem unavailable\n");
        }
    }
    if page == "storage" {
        out.push_str("\n<b>Network interfaces</b>\n");
        let mut net: Vec<_> = s.net.iter().collect();
        let activity = |n: &Nic| {
            n.rx_rate
                .unwrap_or(0)
                .saturating_add(n.tx_rate.unwrap_or(0))
        };
        net.sort_by_key(|(_, n)| std::cmp::Reverse((activity(n), n.rx.saturating_add(n.tx))));
        if net.is_empty() {
            out.push_str("No non-loopback interfaces\n");
        }
        let rate = |n: Option<u64>| {
            n.map(|v| format!("{}/s", bytes(v)))
                .unwrap_or_else(|| "sampling…".into())
        };
        for (name, nic) in net.iter().take(6) {
            writeln!(
                out,
                "<code>{}</code>   ↓ {}   ↑ {}\n   Received {} · sent {}",
                escape(name),
                rate(nic.rx_rate),
                rate(nic.tx_rate),
                bytes(nic.rx),
                bytes(nic.tx)
            )
            .unwrap();
        }
        if net.len() > 6 {
            writeln!(out, "Showing the 6 busiest of {} interfaces", net.len()).unwrap();
        }
    }
    write!(out, "\n<i>{}</i>", stamp(s.at, 100)).unwrap();
    out
}

fn security_page(page: &str, s: &Security) -> String {
    let mut out = if page == "ssh" {
        head("⚿", "SSH · last 24 hours")
    } else {
        head("⛨", "Fail2ban")
    };
    if page == "ssh" {
        match &s.ssh {
            Err(e) => writeln!(out, "\n{}", escape(e)).unwrap(),
            Ok(a) => {
                writeln!(
                    out,
                    "\n<b>{} accepted</b> · <b>{} failed</b>\n{} distinct failed source IPs",
                    a.accepted, a.failed, a.sources
                )
                .unwrap();
                if a.capped {
                    out.push_str("⚠ Counts cover the newest 10,000 SSH journal entries.\n");
                }
                if !a.methods.is_empty() {
                    writeln!(
                        out,
                        "Auth methods  {}",
                        a.methods
                            .iter()
                            .take(6)
                            .map(|(k, v)| format!("{} ×{v}", escape(k)))
                            .collect::<Vec<_>>()
                            .join(" · ")
                    )
                    .unwrap();
                }
                if !a.recent.is_empty() {
                    out.push_str("\n<b>Recent successful logins</b>\n");
                    for login in &a.recent {
                        writeln!(
                            out,
                            "{}  ·  <code>{}</code>  ·  {} ago",
                            escape(&login.user),
                            login.ip,
                            age(now().saturating_sub(login.at))
                        )
                        .unwrap();
                    }
                }
                if !a.top.is_empty() {
                    out.push_str("\n<b>Top failed sources</b>\n");
                    for (ip, n) in &a.top {
                        writeln!(out, "<code>{ip}</code>   ×{n}").unwrap();
                    }
                }
            }
        }
    } else {
        match &s.jails {
            Err(e) => writeln!(out, "\n{}", escape(e)).unwrap(),
            Ok(jails) => {
                let active: u64 = jails.values().flatten().map(|j| j.active).sum();
                let missing = jails.values().filter(|j| j.is_none()).count();
                writeln!(
                    out,
                    "\n<b>{} jails</b> · {active} active jail bans",
                    jails.len()
                )
                .unwrap();
                if missing > 0 {
                    writeln!(out, "⚠ {missing} unavailable · totals are partial").unwrap();
                }
                let mut entries: Vec<_> = jails.iter().collect();
                entries.sort_by_key(|(_, j)| std::cmp::Reverse(j.as_ref().map(|j| j.active)));
                for (name, jail) in entries.iter().take(10) {
                    write!(out, "\n<b>{}</b>  ", escape(name)).unwrap();
                    if let Some(j) = jail {
                        writeln!(
                            out,
                            "{} active · {} bans · {} failures",
                            j.active, j.bans, j.failed
                        )
                        .unwrap();
                        if !j.sample.is_empty() {
                            writeln!(
                                out,
                                "<code>{}</code>",
                                j.sample
                                    .iter()
                                    .map(ToString::to_string)
                                    .collect::<Vec<_>>()
                                    .join("  ")
                            )
                            .unwrap();
                        }
                    } else {
                        out.push_str("status unavailable\n");
                    }
                }
                if entries.len() > 10 {
                    out.push_str("Showing the 10 jails with the most active bans.\n");
                }
                out.push_str("\nBan and failure totals are Fail2ban jail counters.\n");
            }
        }
    }
    write!(out, "\n<i>{}</i>", stamp(s.at, 450)).unwrap();
    out
}
pub fn render(page: &str, dir: &Path) -> String {
    match page {
        "ssh" | "jails" => read_json(&dir.join("security.json"))
            .map(|s| security_page(page, &s))
            .unwrap_or_else(|_| "◷ Waiting for the host security collector.".into()),
        "release" | "confirm" | "apply" => {
            let status = std::fs::read_to_string(dir.join("release.txt"))
                .unwrap_or_else(|_| "Awaiting first release check".into());
            let mut out = format!(
                "↑ <b>Release</b>\n\nRunning  <code>{}</code>\nUpstream  <code>origin/main</code>\n\n{}",
                escape(&REV.chars().take(12).collect::<String>()),
                escape(status.trim())
            );
            if page == "confirm" {
                out.push_str("\n\nInstall the latest fast-forward revision from your repository?");
            }
            if page == "apply" {
                out.push_str("\n\nUpdate check requested. Refresh for the result.");
            }
            out
        }
        _ => read_json(&dir.join("host.json"))
            .map(|s| host_page(page, &s))
            .unwrap_or_else(|_| "◷ Waiting for the first host sample.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escapes_external_labels_and_removes_direction_controls() {
        assert_eq!(escape("<a&>\u{202e}\n"), "&lt;a&amp;&gt;");
    }
    #[test]
    fn meters_and_warmup_samples() {
        assert!(meter(100).contains("▰▰▰▰▰▰▰▰▰▰"));
        assert_eq!(spark([None, Some(0), Some(100)].into_iter()), "·▁█");
    }
}
