use crate::{Result, dashboard, now};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

#[derive(Debug)]
struct ApiError {
    code: u64,
    retry: u64,
    unchanged: bool,
}
impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Telegram API error {}", self.code)
    }
}
impl std::error::Error for ApiError {}

struct Telegram {
    token: String,
}

impl Telegram {
    fn call(&self, method: &str, body: Value) -> Result<Value> {
        // Put both the token and request in curl's stdin, outside the process argument list.
        let payload = body.to_string().replace('\\', "\\\\").replace('"', "\\\"");
        let config = format!(
            "url = \"https://api.telegram.org/bot{}/{method}\"\nheader = \"Content-Type: application/json\"\ndata-binary = \"{payload}\"\n",
            self.token
        );
        let mut child = Command::new("curl")
            .args([
                "--disable",
                "--silent",
                "--proto",
                "=https",
                "--connect-timeout",
                "8",
                "--max-time",
                "40",
                "--config",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let sent = child
            .stdin
            .take()
            .ok_or("curl stdin unavailable")?
            .write_all(config.as_bytes());
        let res = child.wait_with_output()?;
        sent?;
        if !res.status.success() {
            return Err("Telegram transport unavailable".into());
        }
        let mut response: Value = serde_json::from_slice(&res.stdout)?;
        if response["ok"] != true {
            return Err(ApiError {
                code: response["error_code"].as_u64().unwrap_or(0),
                retry: response["parameters"]["retry_after"].as_u64().unwrap_or(0),
                unchanged: response["description"]
                    .as_str()
                    .is_some_and(|s| s.contains("message is not modified")),
            }
            .into());
        }
        Ok(response["result"].take())
    }
}

#[derive(Debug, PartialEq)]
struct Event<'a> {
    page: &'a str,
    edit: Option<i64>,
    callback: Option<&'a str>,
}
fn authorized(msg: &Value, from: &Value, owner: i64) -> bool {
    msg["chat"]["type"] == "private"
        && msg["chat"]["id"].as_i64() == Some(owner)
        && from["id"].as_i64() == Some(owner)
}
fn event(update: &Value, owner: i64) -> Option<Event<'_>> {
    if let Some(q) = update.get("callback_query") {
        let msg = &q["message"];
        if !authorized(msg, &q["from"], owner) {
            return None;
        }
        let page = q["data"].as_str()?;
        if !dashboard::PAGES.contains(&page) {
            return None;
        }
        return Some(Event {
            page,
            edit: Some(msg["message_id"].as_i64()?),
            callback: Some(q["id"].as_str()?),
        });
    }
    let msg = &update["message"];
    if !authorized(msg, &msg["from"], owner) {
        return None;
    }
    let cmd = msg["text"]
        .as_str()?
        .split_whitespace()
        .next()?
        .split('@')
        .next()?;
    let page = match cmd {
        "/start" | "/menu" | "/help" => "menu",
        "/status" => "home",
        "/cpu" => "compute",
        "/io" => "storage",
        "/ssh" => "ssh",
        "/jails" => "jails",
        "/version" => "release",
        "/update" => "confirm",
        _ => return None,
    };
    Some(Event {
        page,
        edit: None,
        callback: None,
    })
}
fn dispatch(api: &Telegram, dir: &Path, owner: i64, event: Event<'_>) -> Result<()> {
    if let Some(id) = event.callback {
        let _ = api.call("answerCallbackQuery", json!({"callback_query_id":id}));
    }
    let mut body = json!({"chat_id":owner, "reply_markup":dashboard::keyboard(event.page)});
    if let Some(id) = event.edit {
        body["message_id"] = json!(id);
    }
    let editing = event.edit.is_some();
    if event.page == "menu" {
        let mut rich = body.clone();
        rich["rich_message"] = json!({"html":dashboard::menu(dir)});
        let method = if editing {
            "editMessageText"
        } else {
            "sendRichMessage"
        };
        match api.call(method, rich) {
            Ok(_) => return Ok(()),
            Err(e)
                if e.downcast_ref::<ApiError>()
                    .is_some_and(|a| matches!(a.code, 400 | 404) && !a.unchanged) =>
            {
                eprintln!("Telegram declined rich formatting; sending the compact menu");
            }
            Err(e) => return Err(e),
        }
    }
    let mut text = dashboard::render(event.page, dir);
    if event.page == "apply" && fs::write("/run/vpscope/update-request", now().to_string()).is_err()
    {
        text = "Update request failed. Check vpscope-update.path and the request file mount on the VPS.".into();
    }
    body["text"] = json!(text);
    body["parse_mode"] = json!("HTML");
    api.call(
        if editing {
            "editMessageText"
        } else {
            "sendMessage"
        },
        body,
    )?;
    Ok(())
}

fn configure_menu(api: &Telegram, owner: i64) -> Result<()> {
    let commands = [
        ("menu", "🛰 Open the dashboard"),
        ("status", "📊 Host overview"),
        ("cpu", "🧠 CPU and memory trends"),
        ("io", "💾 Disk and network"),
        ("ssh", "🔑 SSH logins"),
        ("jails", "🛡 Fail2ban jails"),
        ("version", "📦 Releases"),
        ("update", "Check for an upstream update"),
    ]
    .map(|(command, description)| json!({ "command":command,"description":description }));
    api.call(
        "setMyCommands",
        json!({"scope":{"type":"chat","chat_id":owner},"commands":commands}),
    )?;
    api.call(
        "setChatMenuButton",
        json!({"chat_id":owner, "menu_button":{"type":"commands"}}),
    )?;
    Ok(())
}

fn register_menu(api: &Telegram, owner: i64) -> bool {
    if let Err(e) = configure_menu(api, owner) {
        eprintln!("Could not register the chat menu: {e}");
        return false;
    }
    true
}

pub fn run(dir: &Path) -> Result<()> {
    let token = fs::read_to_string("/run/vpscope/credentials/token")?
        .trim()
        .to_owned();
    let owner: i64 = fs::read_to_string("/run/vpscope/credentials/owner")?
        .trim()
        .parse()?;
    let valid_token = token.split_once(':').is_some_and(|(id, key)| {
        !id.is_empty()
            && id.bytes().all(|c| c.is_ascii_digit())
            && !key.is_empty()
            && key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    });
    if owner <= 0 || !valid_token {
        return Err("invalid Telegram owner ID or bot token format".into());
    }
    let api = Telegram { token };
    api.call("getMe", json!({}))?;
    let mut menu_ready = register_menu(&api, owner);
    let mut offset = 0i64;
    let mut backoff = 1u64;
    loop {
        let batch = api.call("getUpdates",json!({"offset":offset,"timeout":25,"limit":20,"allowed_updates":["message","callback_query"]}));
        let result = batch.and_then(|rows| -> Result<()> {
            let rows = rows.as_array().ok_or("invalid Telegram updates response")?;
            fs::write("/tmp/vpscope-heartbeat", now().to_string())?;
            if rows.is_empty() {
                offset = 0;
            }
            for row in rows {
                let id = row["update_id"]
                    .as_i64()
                    .ok_or("missing Telegram update ID")?;
                if let Some(action) = event(row, owner) {
                    if !menu_ready {
                        menu_ready = register_menu(&api, owner);
                    }
                    if let Err(e) = dispatch(&api, dir, owner, action) {
                        if !e
                            .downcast_ref::<ApiError>()
                            .is_some_and(|a| matches!(a.code, 400 | 403))
                        {
                            return Err(e);
                        }
                        if !e.downcast_ref::<ApiError>().is_some_and(|a| a.unchanged) {
                            eprintln!("Telegram declined one response: {e}");
                        }
                    }
                }
                offset = id + 1;
            }
            Ok(())
        });
        if let Err(e) = result {
            let delay = backoff.max(e.downcast_ref::<ApiError>().map_or(0, |a| a.retry));
            eprintln!("{e}; retrying in {delay}s");
            thread::sleep(Duration::from_secs(delay));
            backoff = (backoff * 2).min(30);
        } else {
            backoff = 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_owner_in_own_private_chat_can_read_or_update() {
        let mut q = json!({"callback_query":{"data":"apply","id":"abc","from":{"id":17},"message":{"chat":{"type":"private","id":17},"message_id":1}}});
        assert_eq!(event(&q, 17).unwrap().page, "apply");
        assert!(event(&q, 18).is_none());
        q["callback_query"]["from"]["id"] = json!(18);
        assert!(event(&q, 17).is_none());
        q["callback_query"]["from"]["id"] = json!(17);
        q["callback_query"]["message"]["chat"]["type"] = json!("group");
        assert!(event(&q, 17).is_none());
    }
    #[test]
    fn update_command_requires_a_second_action() {
        let msg = json!({"message":{"text":"/update","from":{"id":17},"chat":{"id":17,"type":"private"}}});
        assert_eq!(event(&msg, 17).unwrap().page, "confirm");
        assert!(event(&msg, 19).is_none());
    }
}
