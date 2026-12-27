//! Managing sessions from a phone (`manage {op, …}`, API 66), as Kelpie's window does it (`daemon/manage.rs`). It needs `write`: a phone that types
//! into a shell could do all of this anyway, and one that only watches can do none of it.
//!
//! - One session (`id`): `rename {name}`, `stop`, `setting {setting, value}` (a chat's model, effort, mode, or what its agent offers), `restart` (a terminal session that ended goes on with its conversation), `close`; `turns`,
//!   `turn {n}` (its files, and what an undo would do to each), `turn_diff {n, path}`, `undo {n, paths, confirm}`; `procs`,
//!   `kill {pid, start_time, exe}`, `open_page {url}` (a tab in the window).
//!   What Kelpie's window does itself, so it has to be open: `accounts {id?, refresh}`, `account_switch {account}`, `chat_resume`, `fork {where}`.
//! - The computer: `preview {port}`: the page a program serves there, for the phone's own browser (`preview.rs`). `account_use {agent, account}` (through the window too), `usage`, `autos`, `auto_run | auto_enable {auto, on}`, `autos_pause {on}`. A command nobody approved in the window does not run.
//!
//! What changes something is in the audit log.

use serde_json::{json, Value};

use super::files::{BURST, RATE};
use super::pr::refusal_reply;
use super::{refuse, take_device_token, Conn, Permission, Refusal, Verb, SLOW_AFTER};

/// What an op changed, for the log; `None` for one that only looks.
fn deed(req: &Value) -> Option<String> {
    let text = |k: &str| req[k].as_str().unwrap_or_default().chars().take(120).collect::<String>();
    let op = req["op"].as_str()?;
    let on = if req["on"] == true { "on" } else { "off" };
    let what = match op {
        "rename" => format!("rename to {}", text("name")),
        "stop" | "restart" | "close" => op.into(),
        "setting" => format!("set {} to {}", text("setting"), text("value")),
        "account_use" => format!("use account {} for {}", req["account"].as_str().unwrap_or("default"), text("agent")),
        "account_switch" => format!("change account to {}", req["account"].as_str().unwrap_or("default")),
        "chat_resume" => "resume the chat".into(),
        "fork" => format!("fork ({})", text("where")),
        "undo" => format!("undo turn {} in {} files", req["n"], req["paths"].as_array().map_or(0, Vec::len)),
        "kill" => format!("stop process {}", req["pid"]),
        "open_page" => format!("open {}", text("url")),
        "auto_run" => format!("run automation {}", text("auto")),
        "auto_enable" => format!("turn automation {} {on}", text("auto")),
        "autos_pause" => format!("pause automations {on}"),
        _ => return None,
    };
    Some(match req["id"].as_str() {
        Some(id) => format!("{id}: {what}"),
        None => what,
    })
}

impl Conn {
    /// Answered later, on the bulk lane: Git, a look at the processes and a program that takes its time to end all take a while.
    pub(super) fn manage(&self, granted: Permission, req: &Value, tag: Option<Value>) -> Option<Value> {
        if let Err(r) = self.may_manage(granted, req) {
            return Some(refusal_reply(&tag, r));
        }
        let (daemon, device, out, req) = (self.daemon.clone(), self.device.clone(), self.out.clone(), req.clone());
        if req["op"] == "preview" {
            let (route, origin) = (self.route, self.page_origin.clone());
            tokio::spawn(async move {
                let port = req["port"].clone();
                let r = Conn::preview(daemon.clone(), device.clone(), route, origin, req).await;
                daemon.mobile.audit(&device, "manage", &format!("open port {port} on the phone{}", if r.is_ok() { "" } else { " (refused)" }));
                let reply = r.map_or_else(|r| refusal_reply(&tag, r), |v| json!({"type": "ack", "req": tag, "manage": v}));
                let _ = tokio::time::timeout(SLOW_AFTER, out.send(reply.to_string())).await;
            });
            return None;
        }
        tokio::spawn(async move {
            let done = tokio::task::spawn_blocking(move || {
                let r = daemon.manage(&req);
                // An undo that asks first has changed nothing.
                let asks = r.as_ref().is_ok_and(|v| v["applied"] == false);
                if let Some(deed) = deed(&req).filter(|_| !asks) {
                    daemon.mobile.audit(&device, "manage", &format!("{deed}{}", if r.is_ok() { "" } else { " (refused)" }));
                }
                r.map_err(|e| refuse("failed", format!("{e:#}")))
            });
            let reply = match done.await.unwrap_or_else(|_| Err(refuse("failed", "That did not finish."))) {
                Ok(v) => json!({"type": "ack", "req": tag, "manage": v}),
                Err(r) => refusal_reply(&tag, r),
            };
            let _ = tokio::time::timeout(SLOW_AFTER, out.send(reply.to_string())).await;
        });
        None
    }

    fn may_manage(&self, granted: Permission, req: &Value) -> Result<(), Refusal> {
        self.verb_allowed(Verb::Manage, granted, req)?;
        if !take_device_token(&self.daemon.mobile.files.rate, &self.device, RATE, BURST) {
            return Err(refuse("rate_limited", "Asking too often: wait a moment."));
        }
        // A session named wrongly is refused here, as for every other verb.
        if !req["id"].is_null() {
            self.entry(req)?;
        }
        Ok(())
    }
}
