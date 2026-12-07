mod bot;
mod dashboard;
mod metrics;
mod security;

use serde::{Serialize, de::DeserializeOwned};
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const DATA: &str = "/var/lib/vpscope/snapshots";
const REV: &str = match option_env!("VPSCOPE_REVISION") {
    Some(rev) => rev,
    None => "development",
};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

// Readers always see a complete sample, even across a container restart.
fn publish(path: &Path, data: &impl Serialize) -> Result<()> {
    let tmp = path.with_extension("new");
    fs::write(&tmp, serde_json::to_vec(data)?)?;
    fs::rename(tmp, path)?;
    Ok(())
}

fn run() -> Result<()> {
    let dir = Path::new(DATA);
    match std::env::args().nth(1).as_deref() {
        Some("sample") => metrics::collect(dir),
        Some("security") => security::collect(dir),
        Some("bot") => bot::run(dir),
        Some("health") => {
            let at: u64 = fs::read_to_string("/tmp/vpscope-heartbeat")?.parse()?;
            if now().abs_diff(at) > 100 {
                return Err("poll heartbeat expired".into());
            }
            Ok(())
        }
        Some("version") => {
            println!("{REV}");
            Ok(())
        }
        _ => Err("usage: vpscope {bot|sample|security|health|version}".into()),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("vpscope: {e}");
        std::process::exit(1);
    }
}
