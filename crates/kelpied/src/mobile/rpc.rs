use super::*;

// ---------- RPCs (from the desktop app) ----------

impl Mobile {
    /// A project's name as the app last sent it.
    pub fn project_name(&self, id: &str) -> Option<String> {
        self.projects.lock().get(id).cloned()
    }

    /// The launch catalogue's project `key` names, as (id, name, path): by id for anyone, by name or folder path too
    /// (the task board's filing). None until the app has sent the catalogue since this daemon started.
    pub fn find_project(&self, key: &str) -> Option<(String, String, String)> {
        let launch = self.launch.lock();
        let cat = launch.as_ref().ok()?;
        cat.projects
            .iter()
            .find(|p| p.id == key || p.name == key || p.path == key)
            .map(|p| (p.id.clone(), p.name.clone(), p.path.clone()))
    }

    /// The phone web app's address while phone access is on: the Tailscale origin when there is one, which opens away from home too.
    pub fn running_url(&self) -> Option<String> {
        let running = self.running.lock();
        let r = running.as_ref()?;
        if let Some(origin) = &r.ts_origin {
            return Some(format!("https://{origin}/"));
        }
        let addr = r.listeners.addrs().into_iter().next()?;
        Some(format!("{}://{}/", if r.tls { "https" } else { "http" }, listen::host(&addr)))
    }

    pub fn set_projects(&self, params: &Value) {
        let map = params.get("projects").and_then(Value::as_object).map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default();
        *self.projects.lock() = map;
    }

    /// The launch catalogue's entry for an agent `kind`: its arguments and environment as the person starts it from
    /// the window. None while no catalogue was sent since this daemon started (or the last was refused), or the kind
    /// is not in it — the board's dispatches then wait for the window to open once.
    pub fn catalogue_agent(&self, kind: &str) -> Option<(Vec<String>, std::collections::BTreeMap<String, String>)> {
        let launch = self.launch.lock();
        let cat = launch.as_ref().ok()?;
        cat.agents.iter().find(|a| a.kind == kind).map(|a| (a.args.clone(), a.env.clone()))
    }

    /// `mobile.set_launch`: the whole launch catalogue in place of the last (`launch`). Kept in memory only, and never logged: profile
    /// environments can hold keys. A catalogue that is refused clears the last one too: what it held may be what the person just changed
    /// (bypass turned off), so phones start nothing until the app sends one that is accepted. The error says why, for the app to show.
    pub fn set_launch(&self, params: &Value) -> Result<()> {
        let parsed = launch::parse(params);
        let mut held = self.launch.lock();
        match parsed {
            Ok(c) => {
                *held = Ok(c);
                Ok(())
            }
            Err(why) => {
                *held = Err(launch::Missing::Refused);
                Err(anyhow!(why))
            }
        }
    }

    /// The phone's `new_options`, with `installed` the agents found on this computer.
    pub(super) fn launch_options(&self, installed: &[&str]) -> Result<Value, (&'static str, String)> {
        launch::options(self.launch.lock().as_ref().map_err(|m| *m), installed)
    }

    /// The Tailscale origin (`<name>:8443`) while this computer is published.
    pub fn tailscale_origin(&self) -> Option<String> {
        self.running.lock().as_ref().and_then(|r| r.ts_origin.clone())
    }

    pub(super) fn loopback_port(&self) -> Option<u16> {
        self.running.lock().as_ref().and_then(|r| r.loopback.as_ref().map(|l| l.port))
    }

    /// Sets the origin phones are told; true when that changed something. With the mode off there is none: a look that read it as on can get here after turning off
    /// has cleared the origin, and nothing would clear it again.
    pub(super) fn set_tailscale_origin(&self, origin: Option<String>) -> bool {
        let listeners = {
            let c = self.config.lock();
            let mut running = self.running.lock();
            let Some(r) = running.as_mut() else { return false };
            let origin = origin.filter(|_| c.tailscale);
            if r.ts_origin == origin {
                return false;
            }
            r.ts_origin = origin;
            r.listeners.clone()
        };
        advertise(self, &listeners);
        self.relay_note_origin();
        true
    }

    /// The loopback port our entry forwards to is this one, from before the entry is written: whatever becomes of the command, what it leaves can be told for ours.
    /// With the mode off the entry counts as still to go until the turn-on finishes: a daemon that dies in between removes it at its next start.
    pub(super) fn remember_port(&self, port: u16) {
        {
            let mut c = self.config.lock();
            c.tailscale_port = Some(port);
            c.tailscale_remove = c.tailscale_remove || !c.tailscale;
        }
        self.keep();
    }

    /// What became of removing our entry. When it could not be done that is kept, and tried again when Tailscale is next looked at. When it was,
    /// the port is forgotten: an entry someone makes on it later is theirs.
    pub(super) fn removal_done(&self, removed: bool) {
        {
            let mut c = self.config.lock();
            c.tailscale_remove = !removed;
            if removed && !c.tailscale {
                c.tailscale_port = None;
            }
        }
        self.keep();
    }

    /// Stops the listener behind Tailscale Serve and what came through it.
    pub(super) fn stop_loopback(&self) {
        let stopped = self.running.lock().as_mut().and_then(|r| r.loopback.take());
        if let Some(l) = stopped {
            l.stop.cancel();
        }
        self.set_tailscale_origin(None);
    }

    /// A pairing QR code, whose link opens this daemon's page: at the Tailscale origin while there is one, unless `plain` asks for this
    /// network's own address (the separate, read-only pairing). Until a native app exists nothing else can be asked for: a native
    /// client's record has no ceiling below `control` and no cap on its transport.
    pub fn pair_start(&self, plain: bool) -> Result<Value> {
        let (tls, addrs, port, ts) = {
            let running = self.running.lock();
            let r = running.as_ref().ok_or_else(|| anyhow!("turn mobile access on first"))?;
            (r.tls, r.listeners.addrs(), r.port, r.ts_origin.clone().filter(|_| !plain))
        };
        if plain && !self.config.lock().lan_on() {
            bail!("this network's listeners are off, so a phone cannot pair over this network: turn them on in Settings → Mobile");
        }
        let kind = Kind::Pwa;
        let key = self.link_key()?;
        let psk = kelpie_link::random_key().map_err(|e| anyhow!("{e}"))?;
        let lan: Vec<String> = addrs.iter().map(listen::host).collect();
        // A phone can pair through the relay too, with a token from this code, and with no address of this network to bind.
        let relay = if plain { None } else { self.relay_endpoint() };
        // The page the installed app is at, while Tailscale is not publishing it now.
        let relay_host = if ts.is_none() && relay.is_some() { self.relay_live().and_then(|r| r.origin?.strip_prefix("https://").map(str::to_string)) } else { None };
        let over_relay = relay.is_some();
        // The Tailscale origin first, then the relay: what does not fit in a QR code is left out from the end, so they are the last to go.
        let endpoints = ts.iter().map(|a| kelpie_link::Endpoint::tailscale(a)).chain(relay).chain(lan.iter().map(|a| kelpie_link::Endpoint::lan(a))).collect();
        // The secret travels in the fragment: browsers never send it in a request or a Referer.
        let preferred = self.config.lock().ip.clone();
        let host = match ts.as_ref().or(relay_host.as_ref()) {
            Some(origin) => origin.clone(),
            // The address chosen, if something listens there: with Tailscale mode on the server also runs with this network's listeners down.
            None => preferred.and_then(|ip| ip.parse::<IpAddr>().ok()).filter(|ip| addrs.iter().any(|a| a.ip() == *ip)).map(|ip| listen::host(&SocketAddr::new(ip, port))).or_else(|| lan.first().cloned()).ok_or_else(|| anyhow!("no address to pair on"))?,
        };
        let secure = tls || ts.is_some() || relay_host.is_some();
        let scheme = if secure { "https" } else { "http" };
        let page_kind = if ts.is_some() || relay_host.is_some() {
            PageKind::Ts
        } else if tls {
            PageKind::Own
        } else {
            PageKind::Plain
        };
        self.new_code(psk, kind, PageOrigin { kind: page_kind, origin: format!("{scheme}://{host}") });
        if over_relay {
            self.relay_pair(&psk);
        }
        let (link, qr) = pair_link(scheme, &host, kelpie_link::QrPayload { dpk: key.public, psk, endpoints, name: listen::hostname() })?;
        // Whether a phone that pairs at this link can have a passkey, and so type while the lock is on.
        let passkey = webauthn::rp_id(&format!("{scheme}://{host}")).is_some();
        // `tailscale`: the link is the installed app's origin, so the app can scan it; `relay`: a phone may pair through the relay too.
        Ok(json!({"url": link, "qr": qr_svg(&qr), "expires_in": CODE_TTL.as_secs(), "kind": kind.name(), "tls": secure, "tailscale": ts.is_some() || relay_host.is_some(), "relay": over_relay, "passkey": passkey, "hosted": false}))
    }

    /// A pairing QR code for the app the relay hosts at its own origin: the link opens that page, and the only way it names to this computer is the relay (a page
    /// there can use neither this network's addresses nor Tailscale's). The relay must be on, connected, of a version that takes several origins, and serving the
    /// page (`relay::hosted_check`, which the caller runs first).
    pub fn pair_start_hosted(&self) -> Result<Value> {
        ensure!(self.running.lock().is_some(), "turn mobile access on first");
        let hosted = self.hosted_ready()?;
        let relay = self.relay_endpoint().ok_or_else(|| anyhow!("turn the relay on first"))?;
        let kind = Kind::Pwa;
        let key = self.link_key()?;
        let psk = kelpie_link::random_key().map_err(|e| anyhow!("{e}"))?;
        self.new_code(psk, kind, PageOrigin { kind: PageKind::Hosted, origin: hosted.clone() });
        // The room lets the page in before its token is told: the control queue keeps that order.
        self.relay_note_origin();
        self.relay_pair(&psk);
        let host = hosted.strip_prefix("https://").unwrap_or(&hosted);
        let (link, qr) = pair_link("https", host, kelpie_link::QrPayload { dpk: key.public, psk, endpoints: vec![relay], name: listen::hostname() })?;
        let passkey = webauthn::rp_id(&hosted).is_some();
        Ok(json!({"url": link, "qr": qr_svg(&qr), "expires_in": CODE_TTL.as_secs(), "kind": kind.name(), "tls": true, "tailscale": false, "relay": true, "passkey": passkey, "hosted": true}))
    }

    /// Keeps a new pairing code: the oldest goes when too many are live.
    pub(super) fn new_code(&self, psk: [u8; 32], kind: Kind, page: PageOrigin) {
        let mut codes = self.codes.lock();
        codes.retain(|c| c.at.elapsed() < CODE_TTL);
        if codes.len() >= LIVE_CODES {
            codes.remove(0);
        }
        codes.push(Code { psk, kind, page, at: Instant::now(), attempts: HashMap::new() });
    }

    /// The person says no to a pairing request (no verification: it adds nothing).
    pub fn decline(&self, params: &Value) -> Result<()> {
        let id = params.get("id").and_then(Value::as_str).unwrap_or_default();
        let p = self.pending.lock().remove(id).ok_or_else(|| anyhow!("no such request (it may have timed out)"))?;
        self.audit.add("-", "pair_declined", &format!("{}, key {}", p.name, fingerprint(&p.pk)));
        let _ = p.reply.send(None);
        Ok(())
    }

    /// Everything about allowing a pairing request that needs no prompt (the verified app only): the request exists, `code` is
    /// the six digits the phone shows (three wrong ones decline it), and the permission (`read` unless said) is within what
    /// its kind may have. The request keeps waiting: [`Self::commit_approval`] takes it once the person verified.
    pub fn check_approval(&self, params: &Value) -> Result<CheckedApproval> {
        let id = params.get("id").and_then(Value::as_str).unwrap_or_default();
        let typed: String = params.get("code").and_then(Value::as_str).unwrap_or_default().chars().filter(char::is_ascii_digit).collect();
        let wanted = params.get("permission").and_then(Value::as_str).map(|p| Permission::parse(p).ok_or_else(|| anyhow!("unknown permission {p:?}"))).transpose()?.unwrap_or(Permission::Read);
        let mut pending = self.pending.lock();
        let p = pending.get_mut(id).ok_or_else(|| anyhow!("no such request (it may have timed out)"))?;
        if !same(&typed, &p.code) {
            p.tries += 1;
            if p.tries >= CODE_TRIES {
                let p = pending.remove(id).expect("present");
                self.audit.add("-", "lockout", &format!("{}, key {}: wrong code three times", p.name, fingerprint(&p.pk)));
                self.locked_out.store(true, Ordering::SeqCst);
                let _ = p.reply.send(None);
                bail!("wrong code three times: the request was declined; pair the phone again");
            }
            bail!("that is not the code the phone shows");
        }
        if wanted > p.kind.ceiling() {
            let p = pending.remove(id).expect("present");
            let _ = p.reply.send(None);
            bail!("a page in a browser cannot be given {}", wanted.name());
        }
        Ok(CheckedApproval { id: id.to_string(), name: p.name.clone(), fingerprint: fingerprint(&p.pk), permission: wanted })
    }

    /// Adds the device of a checked request, after the person verified. The request must still be there: it may have timed out,
    /// been declined or the phone may have gone during the prompt, and then nothing is added.
    pub fn commit_approval(&self, checked: &CheckedApproval) -> Result<Approved> {
        let wanted = checked.permission;
        let p = self.pending.lock().remove(&checked.id).ok_or_else(|| anyhow!("no such request (it timed out while you were verifying)"))?;
        let key = match self.mac_key(true) {
            Ok(Some(key)) => key,
            failed => {
                let _ = p.reply.send(None);
                let why = failed.err().map_or_else(|| "no key".to_string(), |e| format!("{e:#}"));
                bail!("the credential store did not give the device key ({why}): phone access cannot pair devices on this computer");
            }
        };
        let mut device = Device {
            id: uuid::Uuid::new_v4().to_string(), name: p.name.clone(), pk: kelpie_link::b64(&p.pk), permission: wanted, kind: p.kind, created_at: now_millis(), last_seen: now_millis(), mac: String::new(),
            secure_origin: p.secure_origin, secure_mac: String::new(), page: Some(p.page.origin.clone()), page_kind: Some(p.page.kind), page_mac: String::new(), push: None, lock: None, alerts: None, verified: false,
        };
        store::seal(&mut device, &key);
        let replaced: Vec<(String, String)> = {
            let mut c = self.config.lock();
            // One record per key: pairing a phone again replaces its old record (whose connection then ends).
            let old = c.devices.iter().filter(|d| d.pk == device.pk).map(|d| (d.id.clone(), d.name.clone())).collect();
            c.devices.retain(|d| d.pk != device.pk);
            c.devices.push(device.clone());
            old
        };
        if device.secure_origin {
            self.may_set_up_passkey(&device.id);
        }
        self.keep();
        self.publish_push();
        let replaced_ids = replaced.iter().map(|(id, _)| id.clone()).collect();
        for (id, name) in replaced {
            self.stop_grants(&id);
            self.forget_lock(&id);
            self.forget_push_secret(&id);
            let _ = self.revoked.send(DeviceEvent { id, name, change: "replaced", permission: None });
        }
        self.audit.add(&device.id, "pair", &format!("{}, key {}, {}, {}", device.name, fingerprint(&p.pk), device.kind.name(), device.permission.name()));
        let event = DeviceEvent { id: device.id.clone(), name: device.name.clone(), change: "added", permission: Some(device.permission) };
        let _ = self.revoked.send(event.clone());
        let _ = p.reply.send(Some(device.clone()));
        Ok(Approved { reply: json!({"id": device.id, "permission": device.permission.name()}), event, replaced: replaced_ids })
    }

    /// What the OS prompt asks when `permission` raises what the device may do now; None when it does not (lowering, or no change,
    /// needs nobody). What cannot be applied at all is refused here, with no prompt.
    pub fn raise_prompt(&self, id: &str, permission: Permission) -> Result<Option<crate::user_presence::Prompt>> {
        let lock_on = self.lock_options().on;
        let c = self.config.lock();
        let d = c.devices.iter().find(|d| d.id == id).ok_or_else(|| anyhow!("no such device"))?;
        anyhow::ensure!(d.verified, "this device must be paired again");
        anyhow::ensure!(permission <= record_ceiling(d, lock_on, &self.screen_options()), "{}", ceiling_refusal(d, permission));
        Ok((permission > d.permission).then(|| crate::user_presence::Prompt::Raise { name: d.name.clone(), permission }))
    }

    /// After `device` set up its passkey (`lock_enrol`): control, where `raised_by_passkey` says so, as the desktop's own raise would give it
    /// (`set_permission`, which checks the ceiling again). Its connection starts again with it, after the phone has its reply. Blocking.
    pub(super) fn raise_after_passkey(&self, device: &str) -> Option<DeviceEvent> {
        let (lock_on, screen) = (self.lock_options().on, self.screen_options());
        let due = self.config.lock().devices.iter().any(|d| d.id == device && raised_by_passkey(d, lock_on, &screen));
        if !due {
            return None;
        }
        match self.set_permission(device, Permission::Control) {
            Ok(event) => {
                self.audit.add(device, "permission", &format!("{} given control by itself: its passkey was set up, and phones may control this screen", event.name));
                Some(event)
            }
            Err(e) => {
                tracing::warn!("phone access: {e:#}");
                None
            }
        }
    }

    /// Removes a device (or the name of one paired before kelpie-link). Whatever it controls stops first.
    pub fn revoke(&self, id: &str) -> Result<DeviceEvent> {
        self.stop_grants(id);
        self.forget_lock(id);
        let removed = {
            let mut c = self.config.lock();
            let device = c.devices.iter().position(|d| d.id == id).map(|i| c.devices.remove(i).name);
            device.or_else(|| c.legacy.iter().position(|d| d.id == id).map(|i| c.legacy.remove(i).name))
        };
        let name = removed.ok_or_else(|| anyhow!("no such device"))?;
        // Alerts stop first: a slow disk does not keep them going.
        self.publish_push();
        self.keep();
        self.forget_push_secret(id);
        self.audit.add(id, "revoke", &name);
        let event = DeviceEvent { id: id.to_string(), name, change: "removed", permission: None };
        let _ = self.revoked.send(event.clone());
        Ok(event)
    }

    /// Changes what a device may do (a raise needs the verified app; the dispatcher checks). A lower permission stops its
    /// control at once and makes its connection start again.
    pub fn set_permission(&self, id: &str, permission: Permission) -> Result<DeviceEvent> {
        let key = self.mac_key(true)?.ok_or_else(|| anyhow!("the credential store did not keep the device key"))?;
        let lock_on = self.lock_options().on;
        let screen = self.screen_options();
        let lower = {
            let c = self.config.lock();
            let d = c.devices.iter().find(|d| d.id == id).ok_or_else(|| anyhow!("no such device"))?;
            anyhow::ensure!(d.verified, "this device must be paired again");
            // Lowering is always allowed, whatever the device could be raised to now.
            anyhow::ensure!(permission <= d.permission || permission <= record_ceiling(d, lock_on, &screen), "{}", ceiling_refusal(d, permission));
            permission < d.permission
        };
        // What it controls stops before anything else changes.
        if lower {
            self.stop_grants(id);
        }
        let event = {
            let mut c = self.config.lock();
            let d = c.devices.iter_mut().find(|d| d.id == id).ok_or_else(|| anyhow!("no such device"))?;
            d.permission = permission;
            store::seal(d, &key);
            DeviceEvent { id: id.to_string(), name: d.name.clone(), change: "changed", permission: Some(permission) }
        };
        self.keep();
        self.audit.add(id, "permission", &format!("{} now {}", event.name, permission.name()));
        // Reconnecting picks the new permission up (the device stays paired).
        let _ = self.revoked.send(event.clone());
        Ok(event)
    }

    /// Turns phone access off. Tailscale mode ends with it, and only the person can bring it back: `mobile.enable` is open to the plain
    /// user token and must not publish anything. The serve entry goes in `tailscale::remove_after_off`, which the caller starts.
    pub fn disable(&self) {
        self.stop_all_grants();
        self.forget_all_locks();
        // The relay hears last: what the sessions still say goes first (a removed phone's `revoked`), then nobody is let in there, also when
        // the relay is out of reach now (it is told once it answers).
        let _ = self.relay_wind_down(false);
        {
            let mut c = self.config.lock();
            c.enabled = false;
            // Under the same lock as a turn-on's last step: either it sees this and does not finish, or the mode was on here and goes.
            self.tailscale_ended.fetch_add(1, Ordering::SeqCst);
            if std::mem::replace(&mut c.tailscale, false) {
                c.tailscale_remove = true;
            }
        }
        if let Some(r) = self.running.lock().take() {
            r.listeners.stop_all();
            r.stop.cancel();
        }
        self.codes.lock().clear();
        self.publish_push();
        self.keep();
    }

    /// The kill switch: phone access off (listeners stopped, sockets closed, control stopped) and every device removed, whether
    /// or not it is online. Keeps the keys and needs no verification: it only ever takes access away.
    pub fn revoke_all(&self) -> Vec<DeviceEvent> {
        // Removed before the sockets close, so each phone is told it was removed (`client`).
        let devices: Vec<(String, String)> = {
            let mut c = self.config.lock();
            let all = c.devices.iter().map(|d| (d.id.clone(), d.name.clone())).collect();
            c.devices.clear();
            all
        };
        self.disable();
        for (_, p) in self.pending.lock().drain() {
            let _ = p.reply.send(None);
        }
        self.keep();
        for (id, _) in &devices {
            self.forget_push_secret(id);
        }
        self.audit.add("-", "revoke_all", &format!("phone access off, {} devices removed", devices.len()));
        let events: Vec<DeviceEvent> = devices.into_iter().map(|(id, name)| DeviceEvent { id, name, change: "removed", permission: None }).collect();
        for e in &events {
            let _ = self.revoked.send(e.clone());
        }
        events
    }

    /// Forgets every device and pairing, makes new keys and turns phone access off. Also the way out of a store file
    /// that could not be read (it was copied aside when it was found).
    pub fn reset(&self) -> Vec<DeviceEvent> {
        // Removed before the sockets close, so each phone is told it was removed (`client`).
        let devices: Vec<(String, String)> = {
            let mut c = self.config.lock();
            let all = c.devices.iter().map(|d| (d.id.clone(), d.name.clone())).collect();
            c.devices.clear();
            all
        };
        // The room goes with the keys: its list and ticket would otherwise outlive them.
        let _ = self.relay_wind_down(true);
        self.disable();
        for (_, p) in self.pending.lock().drain() {
            let _ = p.reply.send(None);
        }
        for (id, _) in &devices {
            self.forget_push_secret(id);
        }
        self.relay_forget();
        for key in [K_LINK, K_MAC, destinations::K_VAPID].into_iter().chain(relay::KEYS) {
            if let Err(e) = self.secrets.delete(key) {
                tracing::warn!("phone access reset: {e:#}");
            }
        }
        *self.link_key.lock() = None;
        *self.mac_key.lock() = None;
        self.destinations.forget_vapid();
        {
            let mut c = self.config.lock();
            c.legacy.clear();
            c.version = store::VERSION;
            // Whatever the mode was, and even from a file that could not be used: an entry of ours goes too.
            c.tailscale_remove = c.tailscale_remove || c.tailscale_port.is_some();
            // Sealed with the key that just went: back to the strictest.
            c.lock = None;
            c.relay = None;
            c.screen = None;
        }
        self.check_lock_options();
        self.check_screen_options();
        *self.broken.lock() = None;
        self.keep();
        self.audit.add("-", "reset", "phone access reset: devices forgotten, new keys");
        let events: Vec<DeviceEvent> = devices.into_iter().map(|(id, name)| DeviceEvent { id, name, change: "removed", permission: None }).collect();
        for e in &events {
            let _ = self.revoked.send(e.clone());
        }
        events
    }
}

