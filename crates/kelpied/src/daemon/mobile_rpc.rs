use super::*;

impl Daemon {
    pub(super) fn mobile_rpc(self: &Arc<Self>, client: u64, tx: &ClientTx, id: &Value, method: &str, params: Value) -> Result<Option<Value>> {
        Ok(Some(match method {
            "mobile.status" => {
                // Whether the relay serves the hosted phone app is looked at when someone asks, off this thread; the app hears when it is known.
                crate::mobile::relay::hosted_look(self);
                self.mobile.status(self.client_roles.lock().get(&client) == Some(&crate::auth::Role::App))
            }
            "mobile.load" => {
                if params.get("reset").and_then(Value::as_bool) == Some(true) {
                    self.mobile.load.reset_lags();
                }
                self.mobile.load.report()
            }
            "mobile.enable" => {
                // Binding the listener is async: answer when it is up (or failed).
                let (me, tx, id) = (self.clone(), tx.clone(), id.clone());
                tokio::spawn(async move {
                    let reply = match crate::mobile::enable(me.clone(), params).await {
                        Ok(v) => json!({"id": id, "result": v}),
                        Err(e) => json!({"id": id, "error": {"message": format!("{e:#}")}}),
                    };
                    let _ = tx.send(json_out(&reply));
                    me.broadcast("mobile.updated", json!({}));
                });
                return Ok(None);
            }
            "mobile.disable" => {
                if self.mobile.is_on() {
                    self.mobile.audit("-", "phone_access_off", "turned off");
                }
                self.mobile.disable();
                self.notifier.telegram_off("phone access was turned off");
                crate::mobile::tailscale::remove_after_off(self);
                // Nobody is let in any more: what phones had waiting is not written.
                for e in self.sessions.read().values() {
                    if let Entry::Chat(c) = e {
                        c.drop_phones("revoked");
                    }
                }
                self.broadcast("mobile.updated", json!({}));
                self.mobile.unsaved(crate::mobile::NOT_SAVED_OFF)?;
                json!(true)
            }
            // `{hosted: true}`: a code for the app the relay hosts, once its page was looked at (a request over the network, so never on this thread).
            "mobile.pair_start" if params.get("hosted").and_then(Value::as_bool) == Some(true) => {
                let (me, tx, id) = (self.clone(), tx.clone(), id.clone());
                tokio::spawn(async move {
                    let asker = me.clone();
                    let checked = tokio::task::spawn_blocking(move || crate::mobile::relay::hosted_check(&asker.mobile)).await;
                    let answer = checked.map_err(|_| anyhow!("that did not finish")).and_then(|()| me.mobile.pair_start_hosted());
                    let _ = tx.send(json_out(&rpc_answer(&id, answer)));
                    me.broadcast("mobile.updated", json!({}));
                });
                return Ok(None);
            }
            "mobile.pair_start" => self.mobile.pair_start(params.get("plain").and_then(Value::as_bool) == Some(true))?,
            // Runs the Tailscale CLI, so never on this thread. Only when someone asks: Settings → Mobile, open.
            "mobile.tailscale_status" => {
                let (me, tx, id) = (self.clone(), tx.clone(), id.clone());
                tokio::spawn(async move {
                    let _ = tx.send(json_out(&rpc_answer(&id, crate::mobile::tailscale::status(me).await)));
                });
                return Ok(None);
            }
            // The verified app only (`auth::APP_ONLY`). Turning it off takes access away and asks nobody. Turning it on is checked first, with
            // no prompt (a port someone else uses, Tailscale not ready), then the person verifies, and only then is anything published.
            "mobile.set_tailscale" => {
                if !self.is_verified_app(client) {
                    bail!("this needs the Kelpie app: phone access is decided in Kelpie → Settings → Mobile");
                }
                let on = param(&params, "on")?.as_bool().ok_or_else(|| anyhow!("on must be true or false"))?;
                let (me, tx, id) = (self.clone(), tx.clone(), id.clone());
                tokio::spawn(async move {
                    use crate::mobile::tailscale;
                    let answer = |r: Result<Value>| {
                        let _ = tx.send(json_out(&rpc_answer(&id, r)));
                    };
                    if !on {
                        return answer(tailscale::turn_off(me).await);
                    }
                    let asked_at = match tailscale::check_can_turn_on(&me).await {
                        Ok(at) => at,
                        Err(e) => return answer(Err(e)),
                    };
                    let runtime = tokio::runtime::Handle::current();
                    let asked = me.after_verifying(client, &tx, &id, &params, crate::user_presence::Prompt::Tailscale, move |me| runtime.block_on(tailscale::turn_on(me.clone(), asked_at)));
                    if let Err(e) = asked {
                        answer(Err(e));
                    }
                });
                return Ok(None);
            }
            // The verified app only (`auth::APP_ONLY`). Declining needs nothing more. Allowing is checked first, with no prompt
            // (a wrong code counts, and is answered at once), then the person verifies, and only then is the device added.
            "mobile.approve" => {
                if params.get("allow").and_then(Value::as_bool) != Some(true) {
                    self.mobile.decline(&params)?;
                    self.broadcast("mobile.updated", json!({}));
                    return Ok(Some(json!(false)));
                }
                let checked = self.mobile.check_approval(&params);
                if self.mobile.take_lockout() {
                    self.broadcast("mobile.lockout", json!({"reason": "sas"}));
                    self.broadcast("mobile.updated", json!({}));
                }
                let checked = checked?;
                let prompt = checked.prompt();
                self.after_verifying(client, tx, id, &params, prompt, move |me| {
                    let approved = me.mobile.commit_approval(&checked)?;
                    for old in &approved.replaced {
                        me.drop_device_queues(old, "revoked");
                    }
                    me.broadcast("mobile.device_changed", approved.event.json());
                    me.broadcast("mobile.updated", json!({}));
                    Ok(approved.reply)
                })?;
                return Ok(None);
            }
            "mobile.revoke" => {
                // The permission goes first, then what the device has waiting: a message that was being queued as this runs finds
                // the permission gone (`enqueue_if`), or is dropped here. A turn already written runs on.
                let id = param(&params, "id")?.as_str().unwrap_or_default();
                let event = self.mobile.revoke(id)?;
                self.drop_device_queues(id, "revoked");
                self.broadcast("mobile.device_changed", event.json());
                self.broadcast("mobile.updated", json!({}));
                self.mobile.unsaved(crate::mobile::NOT_SAVED_REMOVED)?;
                json!(true)
            }
            // `mobile.set_write {id, can_write}` is the name from before API 22, kept for one release. One reading of the parameters decides
            // both whether this raises access and what is applied: lowering takes effect at once, raising after the person verified.
            "mobile.set_permission" | "mobile.set_write" => {
                let device = param(&params, "id")?.as_str().unwrap_or_default().to_string();
                let permission = crate::mobile::requested_permission(&params)?;
                let Some(prompt) = self.mobile.raise_prompt(&device, permission)? else {
                    self.apply_permission(&device, permission)?;
                    self.mobile.unsaved(crate::mobile::NOT_SAVED_LOWERED)?;
                    return Ok(Some(json!(true)));
                };
                self.after_verifying(client, tx, id, &params, prompt, move |me| {
                    me.apply_permission(&device, permission)?;
                    Ok(json!(true))
                })?;
                return Ok(None);
            }
            // The kill switch: phone access off and every device removed, online or not. It only takes access away: any
            // connection of the user may ask, with no verification.
            "mobile.revoke_all" => {
                let events = self.mobile.revoke_all();
                self.notifier.telegram_off("every phone was revoked");
                crate::mobile::tailscale::remove_after_off(self);
                for e in self.sessions.read().values() {
                    if let Entry::Chat(c) = e {
                        c.drop_phones("revoked");
                    }
                }
                for event in events {
                    self.broadcast("mobile.device_changed", event.json());
                }
                self.broadcast("mobile.updated", json!({}));
                self.mobile.unsaved(crate::mobile::NOT_SAVED_REMOVED)?;
                json!(true)
            }
            // Keeping unused phones longer (or for ever) weakens phone access: the verified app and the person only.
            "mobile.set_options" => {
                let days = crate::mobile::requested_dormant_days(&params)?;
                match days.and_then(|days| self.mobile.dormant_prompt(days)) {
                    Some(prompt) => {
                        if !self.is_verified_app(client) {
                            bail!("{method} that keeps unused phones longer needs the Kelpie app: change it in Kelpie → Settings → Mobile");
                        }
                        self.after_verifying(client, tx, id, &params, prompt, move |me| {
                            let v = me.mobile.set_options(days);
                            me.broadcast("mobile.updated", json!({}));
                            Ok(v)
                        })?;
                        return Ok(None);
                    }
                    None => {
                        let v = self.mobile.set_options(days);
                        self.broadcast("mobile.updated", json!({}));
                        v
                    }
                }
            }
            // The verified app only (`auth::APP_ONLY`). What takes protection away needs the person; what adds it does not.
            "mobile.set_lock" => {
                if !self.is_verified_app(client) {
                    bail!("this needs the Kelpie app: phone access is decided in Kelpie → Settings → Mobile");
                }
                let next = self.mobile.requested_lock(&params)?;
                if self.mobile.lock_options().weakened_by(&next) {
                    self.after_verifying(client, tx, id, &params, crate::user_presence::Prompt::WeakenLock, move |me| {
                        let v = me.mobile.set_lock(next)?;
                        me.broadcast("mobile.updated", json!({}));
                        Ok(v)
                    })?;
                    return Ok(None);
                }
                let v = self.mobile.set_lock(next)?;
                self.broadcast("mobile.updated", json!({}));
                v
            }
            // The screen's ways (`mobile::screen_policy`). What lets it go more ways (through the relay above all) needs the person; what takes ways
            // away does not.
            "mobile.set_screen" => {
                if !self.is_verified_app(client) {
                    bail!("this needs the Kelpie app: phone access is decided in Kelpie → Settings → Mobile");
                }
                let next = self.mobile.requested_screen(&params)?;
                let was = self.mobile.screen_options();
                if was.widened_by(&next) {
                    // Saying yes to phones controlling the screen is asked as that, whatever else it turns on with it.
                    let prompt = if next.control == Some(true) && was.control != Some(true) { crate::user_presence::Prompt::ScreenControl } else { crate::user_presence::Prompt::RemoteScreen };
                    self.after_verifying(client, tx, id, &params, prompt, move |me| {
                        let v = me.mobile.set_screen(next)?;
                        me.broadcast("mobile.updated", json!({}));
                        Ok(v)
                    })?;
                    return Ok(None);
                }
                let v = self.mobile.set_screen(next)?;
                self.broadcast("mobile.updated", json!({}));
                v
            }
            // Lets a phone set up a new passkey for five minutes: the one way past a passkey that exists, so a stolen phone key cannot.
            "mobile.reset_lock" => {
                let device = param(&params, "id")?.as_str().unwrap_or_default().to_string();
                let prompt = self.mobile.reset_lock_prompt(&device)?;
                self.after_verifying(client, tx, id, &params, prompt, move |me| {
                    me.mobile.reset_lock(&device);
                    me.broadcast("mobile.updated", json!({}));
                    Ok(json!(true))
                })?;
                return Ok(None);
            }
            // Not now, to a phone's request for the computer's button (`lock_ask`): it ends, and the phone hears. Saying no raises nothing, so it asks nobody.
            "mobile.lock_ask_dismiss" => {
                let device = param(&params, "id")?.as_str().unwrap_or_default().to_string();
                let had = self.mobile.lock_ask_end(&device, false);
                if had {
                    self.broadcast("mobile.lock_ask", json!({"id": device, "change": "dismissed"}));
                    self.broadcast("mobile.updated", json!({}));
                }
                json!(had)
            }
            // What phones did: newest first, and whether the log's hash chain holds. `action` keeps one kind of line only (the app reads
            // back the phones' starts, `session_new`, among a line for every key typed); left out, every kind as before. `from` says
            // older lines were left out.
            "mobile.audit" => {
                let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(200) as usize;
                self.mobile.audit_of(limit, params.get("action").and_then(Value::as_str).filter(|a| !a.is_empty()))
            }
            // Forget every phone, make new keys, turn phone access off (also the way out of an unreadable store file). Always verified.
            "mobile.reset" => {
                self.after_verifying(client, tx, id, &params, crate::user_presence::Prompt::Reset, |me| {
                    let events = me.mobile.reset();
                    me.notifier.telegram_off("phone access was reset");
                    crate::mobile::tailscale::remove_after_off(me);
                    for e in me.sessions.read().values() {
                        if let Entry::Chat(c) = e {
                            c.drop_phones("revoked");
                        }
                    }
                    for event in events {
                        me.broadcast("mobile.device_changed", event.json());
                    }
                    me.broadcast("mobile.updated", json!({}));
                    me.mobile.unsaved(crate::mobile::NOT_SAVED_REMOVED)?;
                    Ok(json!(true))
                })?;
                return Ok(None);
            }
            "mobile.set_projects" => {
                self.mobile.set_projects(&params);
                json!(true)
            }
            // What phones may start, as the app resolved it from its profiles; the whole catalogue each time, in memory only.
            "mobile.set_launch" => {
                self.mobile.set_launch(&params)?;
                json!(true)
            }
            // The verified app only (`auth::APP_ONLY`). Turning the relay off asks nobody; turning it on is checked first (an address, a registration key when
            // the room is to be made), then the person verifies, and only then is a room made and a socket opened.
            "mobile.set_relay" => {
                if !self.is_verified_app(client) {
                    bail!("this needs the Kelpie app: phone access is decided in Kelpie → Settings → Mobile");
                }
                use crate::mobile::relay;
                if !param(&params, "on")?.as_bool().ok_or_else(|| anyhow!("on must be true or false"))? {
                    let v = relay::turn_off(self)?;
                    self.broadcast("mobile.updated", json!({}));
                    v
                } else {
                    let asked = relay::check_turn_on(&self.mobile, &params)?;
                    let runtime = tokio::runtime::Handle::current();
                    self.after_verifying(client, tx, id, &params, crate::user_presence::Prompt::Relay, move |me| {
                        let _in_runtime = runtime.enter();
                        let v = relay::turn_on(me, asked)?;
                        me.broadcast("mobile.updated", json!({}));
                        Ok(v)
                    })?;
                    return Ok(None);
                }
            }
            // A new room for a relay that stays slow: the verified app, then the person. It needs the kept registration key, and gives nobody more access.
            "mobile.relay_recreate" => {
                if !self.is_verified_app(client) {
                    bail!("this needs the Kelpie app: phone access is decided in Kelpie → Settings → Mobile");
                }
                let runtime = tokio::runtime::Handle::current();
                self.after_verifying(client, tx, id, &params, crate::user_presence::Prompt::RelayRoom, move |me| {
                    let v = runtime.block_on(crate::mobile::relay::recreate(me.clone()));
                    me.broadcast("mobile.updated", json!({}));
                    v
                })?;
                return Ok(None);
            }
            other => bail!("unknown method {other}"),
        }))
    }
}
