use crate::{Result, now, publish};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::net::IpAddr;
use std::path::Path;
use std::process::Command;

#[derive(Default, Serialize, Deserialize)]
pub struct Ssh {
    pub accepted: u64,
    pub failed: u64,
    pub methods: BTreeMap<String, u64>,
    pub top: Vec<(IpAddr, u64)>,
    pub sources: usize,
    pub recent: VecDeque<Login>,
    pub capped: bool,
}
#[derive(Serialize, Deserialize)]
pub struct Login {
    pub user: String,
    pub ip: IpAddr,
    pub at: u64,
}
#[derive(Serialize, Deserialize)]
pub struct Jail {
    pub active: u64,
    pub bans: u64,
    pub failed: u64,
    pub sample: Vec<IpAddr>,
}
#[derive(Serialize, Deserialize)]
pub struct Security {
    pub at: u64,
    pub ssh: std::result::Result<Ssh, String>,
    pub jails: std::result::Result<BTreeMap<String, Option<Jail>>, String>,
}

fn command(program: &str, args: &[&str], timeout: &str) -> std::result::Result<String, String> {
    let output = Command::new("timeout")
        .args(["-k", "2s", timeout, program])
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .map_err(|_| format!("{program} unavailable"))?;
    if !output.status.success() {
        return Err(format!("{program} unavailable or timed out"));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn ssh_events(text: &str) -> Ssh {
    let rows: Vec<&str> = text.lines().filter(|s| !s.trim().is_empty()).collect();
    let mut ssh = Ssh {
        capped: rows.len() > 10_000,
        ..Ssh::default()
    };
    let mut failures = BTreeMap::<IpAddr, u64>::new();
    for row in rows.iter().skip(rows.len().saturating_sub(10_000)) {
        let Ok(json) = serde_json::from_str::<Value>(row) else {
            continue;
        };
        let Some(msg) = json["MESSAGE"].as_str() else {
            continue;
        };
        let words: Vec<_> = msg.split_whitespace().collect();
        let [kind @ ("Accepted" | "Failed"), method, "for", rest @ ..] = words.as_slice() else {
            continue;
        };
        let rest = rest.strip_prefix(&["invalid", "user"]).unwrap_or(rest);
        let [user, "from", addr, "port", ..] = rest else {
            continue;
        };
        let Ok(ip) = addr.parse::<IpAddr>() else {
            continue;
        };
        if *kind == "Failed" {
            ssh.failed += 1;
            *failures.entry(ip).or_default() += 1;
        } else {
            ssh.accepted += 1;
            *ssh.methods.entry((*method).to_owned()).or_default() += 1;
            let at = json["__REALTIME_TIMESTAMP"]
                .as_str()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or_default()
                / 1_000_000;
            if ssh.recent.len() >= 4 {
                ssh.recent.pop_back();
            }
            ssh.recent.push_front(Login {
                user: user.chars().take(40).collect(),
                ip,
                at,
            });
        }
    }
    ssh.sources = failures.len();
    let mut top: Vec<_> = failures.into_iter().collect();
    top.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    top.truncate(5);
    ssh.top = top;
    ssh
}

fn ssh() -> std::result::Result<Ssh, String> {
    let text = command(
        "journalctl",
        &[
            "-q",
            "--no-pager",
            "--since",
            "24 hours ago",
            "-n",
            "10001",
            "-o",
            "json",
            "--output-fields=MESSAGE",
            "_COMM=sshd",
            "_COMM=sshd-session",
            "_COMM=sshd-auth",
        ],
        "20s",
    )?;
    if text.trim().is_empty() {
        let any = command(
            "journalctl",
            &["-q", "--no-pager", "-n", "1", "-o", "json"],
            "4s",
        )?;
        if any.trim().is_empty() {
            return Err("system journal is empty or unreadable".into());
        }
    }
    Ok(ssh_events(&text))
}

fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .find_map(|(name, val)| {
            (name
                .trim_start_matches(|c: char| !c.is_alphabetic())
                .trim_end()
                == key)
                .then(|| val.trim())
        })
}

fn jail(text: &str) -> Option<Jail> {
    Some(Jail {
        active: field(text, "Currently banned")?.parse().ok()?,
        bans: field(text, "Total banned")?.parse().ok()?,
        failed: field(text, "Total failed")?.parse().ok()?,
        sample: field(text, "Banned IP list")
            .unwrap_or_default()
            .split_whitespace()
            .filter_map(|s| s.parse().ok())
            .take(3)
            .collect(),
    })
}

fn jails() -> std::result::Result<BTreeMap<String, Option<Jail>>, String> {
    let text = command("fail2ban-client", &["status"], "5s")?;
    let list = field(&text, "Jail list").ok_or("unrecognized Fail2ban response")?;
    let mut jails = BTreeMap::new();
    for name in list.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        let stats = command("fail2ban-client", &["status", name], "3s")
            .ok()
            .and_then(|s| jail(&s));
        jails.insert(name.to_owned(), stats);
    }
    Ok(jails)
}

pub fn collect(dir: &Path) -> Result<()> {
    publish(
        &dir.join("security.json"),
        &Security {
            at: now(),
            ssh: ssh(),
            jails: jails(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn auth_lines_handle_ipv6_invalid_users_and_pam_duplicates() {
        let messages = [
            "Failed password for invalid user x from 192.0.2.7 port 22 ssh2",
            "pam_unix(sshd:auth): authentication failure",
            "Accepted publickey for ops from 2001:db8::1 port 50000 ssh2: ED25519 SHA256:key",
        ];
        let json = messages
            .map(|m| {
                serde_json::json!({"MESSAGE":m, "__REALTIME_TIMESTAMP":"123000000"}).to_string()
            })
            .join("\n");
        let s = ssh_events(&json);
        assert_eq!((s.accepted, s.failed, s.sources), (1, 1, 1));
        assert_eq!(s.methods["publickey"], 1);
        assert_eq!(s.recent[0].at, 123);
    }
    #[test]
    fn parses_fail2ban_tree_without_empty_jail_guessing() {
        let s = "Status for the jail: sshd\n|- Filter\n|  `- Total failed: 42\n`- Actions\n   |- Currently banned: 1\n   |- Total banned: 12\n   `- Banned IP list: 2001:db8::1";
        let j = jail(s).unwrap();
        assert_eq!((j.active, j.bans, j.failed, j.sample.len()), (1, 12, 42, 1));
        assert!(jail("broken output").is_none());
    }
}
