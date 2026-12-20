//! Single consumer for the primary Host. SSE invalidates the durable inbox;
//! burst deliveries and the initial replay consequently share one ordering.
mod hosts;
pub(crate) mod menu;
pub(crate) mod routes;
mod settings;
mod voice;

use crate::{App, AppWindow};
use clarp_net::control::Channel;
use serde_json::{Value, json};
use slint::{ComponentHandle, Model};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

const ACTIONS: &[&str] = &[
    "setting.set",
    "setting.patch",
    "host.add",
    "host.switch",
    "host.edit",
    "host.remove",
    "menubar.set",
    "menubar.add",
    "menubar.remove",
    "menubar.reorder",
    "menubar.pin_dashboard",
    "menubar.unpin_dashboard",
    "nav.open",
    "chat.open",
    "audio.mute",
    "audio.unmute",
    "oracle.start",
    "oracle.stop",
    "call.start",
    "call.end",
    "sheet.dismiss",
    "preset.apply",
    "state.refresh",
];
fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
fn field<'a>(p: &'a Value, k: &str) -> Result<&'a str, String> {
    p[k].as_str()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| format!("missing {k}"))
}

fn snapshot(app: &App, w: &AppWindow, device: &str) -> Value {
    let engine = app.engine.borrow();
    let hosts = hosts::list(&engine);
    let nav = w.global::<crate::NavBridge>();
    let actions = nav
        .get_primary_items()
        .iter()
        .chain(nav.get_footer_items().iter())
        .map(|item| item.action.to_string())
        .collect::<Vec<_>>();
    let active = hosts.iter().find(|h| h["active"] == true).map(|h| &h["id"]);
    json!({"device_id":device,"name":std::env::var("HOSTNAME").or_else(|_|std::env::var("COMPUTERNAME")).unwrap_or_else(|_|"Pod Desktop".into()),
        "platform":"desktop","app_version":env!("CARGO_PKG_VERSION"),"active_host_id":active,
        "active_route":routes::current(&engine,w),"active_chat":engine.selected_session(),"active_tab":w.get_surface().as_str(),
        "nav_actions":actions,"live_voice":voice::active(),"workspace":engine.panes().active_workspace(),"active_pane":engine.panes().active_pane_id(),
        "panes":engine.panes().pane_layout(),"hosts":hosts,"settings":settings::read(app,w),
        "supported_actions":ACTIONS})
}

#[derive(Default)]
struct Sync {
    scope: Option<(u64, u64)>,
    last: Value,
    sent: Option<Instant>,
    foreground: bool,
    channel: Option<Channel>,
    device: String,
    retry: Option<Instant>,
}

pub(super) fn start(app: &Rc<App>, w: &AppWindow) -> slint::Timer {
    settings::audio(app);
    menu::sync(app, w);
    let timer = slint::Timer::default();
    let state = Rc::new(RefCell::new(Sync::default()));
    let busy = Rc::new(Cell::new(false));
    let app = app.clone();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(180),
        move || tick(&app, &state, &busy),
    );
    timer
}

struct Batch {
    generation: u64,
    net: Channel,
    device: String,
    upload: Option<Value>,
    pull: bool,
}

impl Sync {
    fn next(&mut self, app: &App, w: &AppWindow, scope: (u64, u64)) -> Option<Batch> {
        if self.retry.is_some_and(|at| at > Instant::now()) {
            return None;
        }
        if self.device.is_empty() {
            let mut e = app.engine.borrow_mut();
            let key = "control/device";
            self.device = e.settings().string(key, "");
            if self.device.is_empty() {
                self.device = format!("device_{}", uuid::Uuid::new_v4().simple());
                e.settings_mut().set(key, self.device.clone());
            }
        }
        let focused = crate::platform::desktop::window_focused();
        let changed = self.scope.map(|v| v.0) != Some(scope.0);
        let reconnect = changed || (focused && !self.foreground);
        self.foreground = focused;
        let heartbeat = self
            .sent
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(30));
        let mut value = snapshot(app, w, &self.device);
        let pull = self.scope != Some(scope) || reconnect || heartbeat;
        let dirty = pull || value != self.last;
        if !dirty {
            return None;
        }
        if changed {
            let (base, token) = app.engine.borrow().endpoint()?;
            self.channel = Channel::new(base, &token).ok();
        }
        let net = self.channel.clone()?;
        self.last = value.clone();
        self.scope = Some(scope);
        value["updated_at_ms"] = json!(now());
        Some(Batch {
            generation: scope.0,
            net,
            device: self.device.clone(),
            upload: dirty.then_some(value),
            pull,
        })
    }
}

fn tick(app: &Rc<App>, state: &Rc<RefCell<Sync>>, busy: &Rc<Cell<bool>>) {
    let Some(w) = app.window.upgrade() else {
        return;
    };
    let scope = app.engine.borrow().control_revision();
    voice::retire(scope.map(|s| s.0));
    if busy.get() {
        return;
    }
    let Some(scope) = scope else {
        let mut s = state.borrow_mut();
        s.scope = None;
        s.channel = None;
        return;
    };
    let Some(batch) = state.borrow_mut().next(app, &w, scope) else {
        return;
    };
    let (busy, state, app) = (busy.clone(), state.clone(), app.clone());
    busy.set(true);
    slint::spawn_local(async move {
        let result = batch.run(&app, &w).await;
        let mut s = state.borrow_mut();
        if result.is_ok() {
            s.sent = Some(Instant::now())
        } else {
            s.scope = None;
            s.retry = Some(Instant::now() + Duration::from_secs(2));
        }
        busy.set(false);
    })
    .expect("control loop runs on Slint");
}

impl Batch {
    async fn run(self, app: &Rc<App>, w: &AppWindow) -> Result<(), String> {
        let rt = app.engine.borrow().runtime();
        let tx = self.net.clone();
        let device = self.device.clone();
        let commands = rt
            .spawn(async move {
                if let Some(value) = self.upload {
                    tx.state(&device, &value).await?;
                }
                if self.pull {
                    tx.pending(&device).await
                } else {
                    Ok(vec![])
                }
            })
            .await
            .map_err(|_| "control sync interrupted")??;
        for command in commands {
            if !current(app, self.generation) {
                break;
            }
            if command["device_id"] != self.device {
                continue;
            }
            let Ok(id) = field(&command, "command_id") else {
                continue;
            };
            let origin = app.engine.borrow().server_id().to_owned();
            let key = format!("{origin}/{id}");
            let previous = app
                .engine
                .borrow()
                .settings()
                .get("control/completed")
                .and_then(|v| v.get(&key))
                .cloned();
            let error = if let Some(prev) = previous {
                prev["error"].clone()
            } else {
                let err = json!(
                    execute(app, w, &self.net, &command, self.generation)
                        .await
                        .err()
                );
                remember(app, &key, &err);
                err
            };
            crate::pump_now(app);
            let mut updated = snapshot(app, w, &self.device);
            updated["updated_at_ms"] = json!(now());
            let receipt = json!({"device_id":self.device,"status":if error.is_null(){"applied"}else{"failed"},"result":{},"error":error,"state":updated});
            let tx = self.net.clone();
            let id = id.to_string();
            let refresh = command["action"] == "state.refresh";
            rt.spawn(async move {
                tx.receipt(&id, &receipt).await?;
                if refresh {
                    tx.state(
                        receipt["device_id"].as_str().unwrap_or_default(),
                        &receipt["state"],
                    )
                    .await?
                }
                Ok::<_, String>(())
            })
            .await
            .map_err(|_| "receipt interrupted")??;
        }
        Ok(())
    }
}

fn current(app: &App, generation: u64) -> bool {
    app.engine
        .borrow()
        .control_revision()
        .is_some_and(|s| s.0 == generation)
}

// Keep outcomes for the full pending TTL, never command parameters or bearers.
fn remember(app: &App, key: &str, error: &Value) {
    let mut engine = app.engine.borrow_mut();
    let settings = engine.settings_mut();
    let mut done = settings
        .get("control/completed")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let at = now();
    done.retain(|_, v| v["at"].as_i64().is_some_and(|t| t > at - 86_400_000));
    done.insert(key.into(), json!({"at":at,"error":error}));
    settings.set("control/completed", Value::Object(done));
}

async fn execute(
    app: &Rc<App>,
    w: &AppWindow,
    net: &Channel,
    c: &Value,
    generation: u64,
) -> Result<(), String> {
    let action = field(c, "action")?;
    let p = &c["params"];
    match action {
        "host.add" | "host.switch" | "host.edit" | "host.remove" => {
            hosts::change(app, action, p, generation).await
        }
        "call.start" | "oracle.start" | "call.end" | "oracle.stop" => {
            voice::execute(app, net, c, generation).await
        }
        "sheet.dismiss" => {
            routes::dismiss(app, w);
            Ok(())
        }
        "state.refresh" => Ok(()),
        "nav.open" | "chat.open" | "preset.apply" => {
            let route = match action {
                "chat.open" => format!("chats/{}", field(p, "session")?),
                "nav.open" => field(p, "route")?.to_string(),
                _ => p["route"].as_str().unwrap_or_default().to_string(),
            };
            routes::validate(app, &route)?;
            let patch = if action == "preset.apply" && !p["settings"].is_null() {
                p["settings"].clone()
            } else {
                json!({})
            };
            settings::validate(app, &patch)?;
            if p["host_id"].is_string() {
                hosts::change(app, "host.switch", p, generation).await?
            }
            if !route.is_empty() {
                routes::open(app, w, &route)?
            }
            settings::apply(app, w, &patch)
        }
        _ => {
            let patch = settings::patch(app, action, p)?;
            settings::validate(app, &patch)?;
            settings::apply(app, w, &patch)
        }
    }
}
