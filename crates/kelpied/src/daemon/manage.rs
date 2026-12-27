//! What a phone manages besides typing (`mobile/manage.rs` says who may): a session's name, its life, the turns it can take back, what it runs,
//! and the computer's automations and spending. Each is what the window's own button does, through the same code.

use super::*;
use crate::ports;
use crate::procs::KillRequest;

const MAX_NAME: usize = 120;
/// The window has this long: an agent is stopped and started again, or a worktree made.
const WINDOW_WAIT: Duration = Duration::from_secs(60);

/// What the window is told of a phone's request: these fields and no others.
fn asked(req: &Value) -> Value {
    json!({"op": req["op"], "id": req["id"], "agent": req["agent"], "account": req["account"], "where": req["where"], "refresh": req["refresh"]})
}

fn text<'a>(req: &'a Value, key: &str) -> Result<&'a str> {
    req[key].as_str().filter(|t| !t.is_empty()).ok_or_else(|| anyhow!("missing `{key}`"))
}

impl Daemon {
    /// The session an op is about: its id and handle.
    fn managed(&self, req: &Value) -> Result<(String, u32, Entry)> {
        let id = text(req, "id")?;
        let handle = self.sessions.read().iter().find(|(_, e)| e.spec().id == id).map(|(h, e)| (*h, e.clone()));
        let (handle, entry) = handle.ok_or_else(|| anyhow!("that session is gone"))?;
        Ok((id.to_string(), handle, entry))
    }

    pub fn manage(self: &Arc<Self>, req: &Value) -> Result<Value> {
        let n = || req["n"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| anyhow!("missing `n`"));
        Ok(match req["op"].as_str().unwrap_or_default() {
            "rename" => {
                let (_, handle, _) = self.managed(req)?;
                let name: String = req["name"].as_str().unwrap_or_default().chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
                let name = name.trim();
                // An empty name gives the session its own title back.
                self.update_spec(handle, &json!({"name": if name.is_empty() { Value::Null } else { json!(name) }}))?;
                json!({})
            }
            "stop" => {
                self.managed(req)?.2.kill();
                json!({})
            }
            "restart" => {
                self.restart(self.managed(req)?.1)?;
                json!({})
            }
            "close" => {
                self.close(self.managed(req)?.1)?;
                json!({})
            }
            "setting" => {
                let (_, _, entry) = self.managed(req)?;
                let Entry::Chat(chat) = &entry else { bail!("only a chat has these settings") };
                chat.choose(text(req, "setting")?, text(req, "value")?, req["legacy"] == true, req["effort"].as_str())?;
                json!({})
            }
            // The window's own code does these (`app/src/lib/phone-ask.ts`): it keeps the accounts, builds a chat's command and copies a conversation.
            "accounts" | "account_use" | "account_switch" | "chat_resume" | "fork" => {
                if !req["id"].is_null() {
                    self.managed(req)?;
                }
                let ask = self.providers.request_within("browser", "phone.ask", asked(req), WINDOW_WAIT);
                tokio::runtime::Handle::current().block_on(ask)?
            }
            "turns" => {
                let (id, _, _) = self.managed(req)?;
                let mut v = self.checkpoints.list(&id, self.checkpoint_why(&id));
                let turns: Vec<Value> = v["records"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|r| r["base"].is_string())
                    .map(|r| json!({"n": r["n"], "kind": r["kind"], "at": r["at"], "files": r["files"], "added": r["added"], "removed": r["removed"], "undo_of": r["undo_of"]}))
                    .collect();
                json!({"turns": turns, "why": v["why"].take()})
            }
            "turn" => {
                let (id, _, _) = self.managed(req)?;
                self.checkpoints.undo_plan(&id, n()?, &self.undo_ctx(&id), &|s| self.session_label(s))?
            }
            "turn_diff" => {
                let (id, _, _) = self.managed(req)?;
                let (diff, cut) = self.checkpoints.file_diff(&id, n()?, text(req, "path")?)?;
                json!({"diff": diff, "cut": cut})
            }
            "undo" => {
                let (id, _, _) = self.managed(req)?;
                let list = |k: &str| req[k].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect::<Vec<_>>());
                // Never "all of them": the phone names the files it showed.
                let paths = list("paths").ok_or_else(|| anyhow!("missing `paths`"))?;
                let confirm = list("confirm").unwrap_or_default();
                let ask = checkpoints::UndoRequest { n: n()?, paths: Some(&paths), confirm: &confirm, at: now_millis() };
                self.checkpoints.undo(&id, &ask, &self.undo_ctx(&id), &|s| self.session_label(s))?
            }
            "procs" => {
                let (id, _, entry) = self.managed(req)?;
                anyhow::ensure!(entry.spec().remote.is_none(), "this session runs on another machine: what it runs is shown on the computer only");
                self.process_overview(&id)?
            }
            "kill" => {
                let (id, _, _) = self.managed(req)?;
                let pid = req["pid"].as_u64().and_then(|p| u32::try_from(p).ok()).ok_or_else(|| anyhow!("missing `pid`"))?;
                let start_time = req["start_time"].as_u64().ok_or_else(|| anyhow!("missing `start_time`"))?;
                let kill = KillRequest { pid, start_time, exe: req["exe"].as_str().map(str::to_string) };
                let report = self.stop_processes(&self.process_target(&id)?, Some(&kill)).map_err(|e| anyhow!(e))?;
                if let Some(r) = report.refused.first() {
                    bail!("{}", serde_json::to_value(r)?["reason"].as_str().unwrap_or("the process was not stopped"));
                }
                json!({})
            }
            "open_page" => {
                let (id, _, _) = self.managed(req)?;
                self.page_open(&json!({"session_id": id, "url": text(req, "url")?}))?
            }
            "usage" => {
                let mut v = self.usage_rpc("usage.get", &json!({}))?;
                let now = now_millis();
                if let Some(agents) = v["agents"].as_object_mut() {
                    let limits = self.agent_limits.lock();
                    for (agent, spent) in agents.iter_mut() {
                        spent["limited_until"] = json!(limits.limited_until(agent, now));
                    }
                }
                let projects: serde_json::Map<String, Value> = v["projects"].as_object().into_iter().flatten().map(|(id, p)| (id.clone(), json!({"today": p["today"], "window": p["window"]}))).collect();
                json!({"agents": v["agents"], "projects": projects})
            }
            // Never an automation's environment, folder or command: they can hold keys.
            "autos" => {
                let store = self.automations.lock();
                let rows: Vec<Value> = store
                    .list
                    .iter()
                    .map(|a| {
                        json!({
                            "id": a.id, "name": a.name, "enabled": a.enabled, "agent": a.kind, "project_id": a.project_id, "on_event": a.trigger.is_some(),
                            "next_run": a.next_run, "last_run": a.last_run, "last_error": a.last_error, "last_note": a.last_note,
                            "needs_approval": a.command_hash().is_some() && !a.approved(),
                        })
                    })
                    .collect();
                json!({"autos": rows, "paused": store.paused})
            }
            "auto_run" => self.run_automation(text(req, "auto")?, false, true).map(|_| json!({}))?,
            "auto_enable" => {
                let (id, on) = (text(req, "auto")?, req["on"].as_bool().ok_or_else(|| anyhow!("missing `on`"))?);
                self.enable_automation(id, on)?;
                json!({})
            }
            "autos_pause" => {
                self.automations.lock().set_paused(req["on"].as_bool().ok_or_else(|| anyhow!("missing `on`"))?)?;
                self.broadcast("automation.changed", json!({}));
                json!({})
            }
            other => bail!("unknown op {other:?}"),
        })
    }

    /// The programs a session started and the ports they listen on; its own process and the agent's are not among them.
    fn process_overview(&self, id: &str) -> Result<Value> {
        let target = self.process_target(id)?;
        let scan = self.procs.scan(std::slice::from_ref(&target)).pop().ok_or_else(|| anyhow!("no answer"))?;
        let own = process::own_pids(&target, &scan);
        let shown: Vec<_> = scan.children.iter().chain(&scan.orphans).filter(|p| !own.contains(&p.pid)).collect();
        let pids: Vec<u32> = shown.iter().map(|p| p.pid).collect();
        let listeners = if pids.is_empty() { Vec::new() } else { ports::listeners(Some(&pids)) };
        let rows: Vec<Value> = shown
            .iter()
            .map(|p| {
                let mut ports: Vec<(u16, String)> = listeners.iter().filter(|l| l.pid == p.pid).map(|l| (l.port, l.host())).collect();
                ports.sort();
                ports.dedup_by_key(|(port, _)| *port);
                let ports: Vec<Value> = ports.into_iter().map(|(port, host)| json!({"port": port, "host": host})).collect();
                json!({"pid": p.pid, "name": p.name, "start_time": p.start_time, "exe": p.exe, "mem": p.mem, "cpu": p.cpu, "ports": ports})
            })
            .collect();
        Ok(json!({"procs": rows}))
    }
}

#[cfg(test)]
impl Daemon {
    pub fn checkpoints_for_test(&self) -> &checkpoints::Checkpoints {
        &self.checkpoints
    }

    pub fn save_automation_for_test(&self, a: Value) -> String {
        self.automations.lock().upsert(serde_json::from_value(a).unwrap()).unwrap().id
    }
}

impl Daemon {
    /// A new worktree of the project in `folder` for a session a phone starts, as one for a sub-session: a branch from its HEAD, named after `hint`.
    pub(crate) fn worktree_for_phone(&self, folder: &str, hint: &str) -> Result<TaskWorktree> {
        let slug = runs::slug(&hint.chars().take(40).collect::<String>());
        let tag = uuid::Uuid::new_v4().simple().to_string();
        create_worktree(folder, &format!("phone-{slug}-{}", &tag[..6]), None, "a worktree needs the project")
    }
}

/// Takes back the worktree of a session that then did not start: nothing is in it yet.
pub(crate) fn drop_phone_worktree(folder: &str, made: &TaskWorktree) {
    if let Some(left) = discard_worktree(folder, made) {
        tracing::warn!("{left}");
    }
}
