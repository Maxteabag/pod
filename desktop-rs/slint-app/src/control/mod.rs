//! Single consumer for the primary Host. SSE invalidates the durable inbox;
//! burst deliveries and the initial replay consequently share one ordering.
pub(crate) mod actions;
pub(crate) mod bindings;
pub(crate) mod registry;
mod composer;
use registry::DesktopCommandRegistry;
mod hosts;
pub(crate) mod menu;
pub(crate) mod routes;
mod settings;
mod voice;

use crate::{App, AppWindow};
use clarp_core::chat_key::ChatKey;
use clarp_core::org_client::{Act, OrgKey, Turn};
use clarp_core::panes::Content;
use clarp_engine::Engine;
use clarp_engine::people::{People, Remote};
use clarp_net::by_agent;
use clarp_net::control::Channel;
use clarp_net::org::OrgHttpClient;
use serde_json::{Value, json};
use slint::{ComponentHandle, Model};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

thread_local! {
    /// Who asked for what runs now, where that is not somebody at this window.
    static REMOTE: RefCell<Option<Remote>> = const { RefCell::new(None) };
    /// It asked for something that it may not do.
    static REFUSED: Cell<Option<Refused>> = const { Cell::new(None) };
}

/// Why an agent was refused something, the last one being the graver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Refused {
    /// Until the person has said yes to it.
    AskThem,
    /// The organization has to be told that an agent does it, and goes by no
    /// such word.
    Unheard,
    /// The computer does not say which agent asks.
    Nameless,
    /// It is theirs alone.
    Theirs,
}

impl Refused {
    /// An agent reads this.
    const fn said(self) -> &'static str {
        match self {
            Self::AskThem => "only the person at this computer can do that, or you once they said yes: ask them on a card first",
            Self::Unheard => "only the person at this computer can do that: their organization cannot be told yet that an agent does it",
            Self::Nameless => "only the person at this computer can do that: it is not known which agent asks for it",
            Self::Theirs => "only the person at this computer can do that",
        }
    }
}

fn refuse(why: Refused) {
    REFUSED.set(REFUSED.get().max(Some(why)));
}

/// The chat that is written in: the one in the active pane, or beside the
/// artifact panel while the reader is there.
pub(crate) fn composer_chat(app: &App) -> Option<ChatKey> {
    composer::chat(app)
}

/// Whether the person does it, here or from another device of theirs, or an
/// agent that they asked to in this very turn. Every button and key is a
/// command too, so without this somebody else's words could act as them.
/// Asked where no organization says what they leave to their agents
/// ([`may`]). Whoever may not is told.
pub(crate) fn at_their_word() -> bool {
    let why = match acting() {
        None | Some(Remote::Person | Remote::Agent(_, Turn::Owner)) => return true,
        Some(Remote::Agent(..)) => Refused::AskThem,
        Some(Remote::Unsaid) => Refused::Nameless,
    };
    refuse(why);
    false
}

/// Whether what runs now may do this for the person in `org`. They may, and
/// so may an agent that they let do it. Whoever else asks for that is told.
pub(crate) fn may(app: &App, org: &OrgKey, act: Act) -> bool {
    goes_by(app, org, |people, remote| people.lets(org, act, remote))
}

/// The same for what waits for the person's own word, whatever they leave to
/// their agents.
pub(crate) fn may_at_their_word(app: &App, org: &OrgKey, act: Act) -> bool {
    goes_by(app, org, |people, remote| people.lets_at_their_word(org, act, remote))
}

/// The same for what nobody is asked about, such as to stop the agents in a
/// chat. The organization hears who does it all the same.
pub(crate) fn may_speak(app: &App, org: &OrgKey) -> bool {
    goes_by(app, org, |people, remote| people.speaks(org, remote))
}

/// `rule` says what somebody may do for the person who is not at this window.
fn goes_by(app: &App, org: &OrgKey, rule: impl Fn(&People, &Remote) -> bool) -> bool {
    let Some(remote) = acting() else { return true };
    let people = app.people.borrow();
    let may = rule(&people, &remote);
    if !may {
        refuse(why_not(&people, org, rule, remote));
    }
    may
}

/// A yes of the person is all that is missing where the same is let through
/// once they gave it.
fn why_not(people: &People, org: &OrgKey, rule: impl Fn(&People, &Remote) -> bool, remote: Remote) -> Refused {
    match remote {
        Remote::Unsaid => Refused::Nameless,
        Remote::Agent(..) if !people.hears_agents(org) => Refused::Unheard,
        Remote::Agent(agent, _) if rule(people, &Remote::Agent(agent.clone(), Turn::Owner)) => Refused::AskThem,
        Remote::Agent(..) | Remote::Person => Refused::Theirs,
    }
}

/// The same for the chat with a teammate.
pub(crate) fn may_in(app: &App, chat: &ChatKey, act: Act) -> bool {
    in_chat(chat, |org| may(app, org, act))
}

/// The same there, for what waits for the person's own word.
pub(crate) fn may_in_at_their_word(app: &App, chat: &ChatKey, act: Act) -> bool {
    in_chat(chat, |org| may_at_their_word(app, org, act))
}

/// The same there, for what nobody is asked about.
pub(crate) fn may_speak_in(app: &App, chat: &ChatKey) -> bool {
    in_chat(chat, |org| may_speak(app, org))
}

fn in_chat(chat: &ChatKey, may: impl FnOnce(&OrgKey) -> bool) -> bool {
    match chat {
        ChatKey::Teammate { org, .. } => may(org),
        ChatKey::Agent(_) => true,
    }
}

/// The same, where there is another way for whoever may not.
pub(crate) fn lets(app: &App, org: &OrgKey, act: Act) -> bool {
    acting().is_none_or(|remote| app.people.borrow().lets(org, act, &remote))
}

/// The way to an organization for whoever acts now. It hears which agent does
/// something there, and goes by what the person leaves to them. Whoever it
/// cannot be told of only reads there: it would take the rest for the
/// person's own.
pub(crate) fn signed(app: &App, org: &OrgKey, client: OrgHttpClient) -> OrgHttpClient {
    let Some(remote) = acting() else { return client };
    let people = app.people.borrow();
    if people.speaks(org, &remote) { people.speaks_for(org, Some(&remote), client) } else { client.only_reading() }
}

/// The same where the person does not belong to the organization yet, so that
/// nothing is known of what it goes by. An agent says who it is. Nothing is
/// done for one that the computer does not name.
pub(crate) fn introduced(client: OrgHttpClient) -> Option<OrgHttpClient> {
    match acting() {
        None | Some(Remote::Person) => Some(client),
        Some(Remote::Agent(agent, turn)) => Some(client.signed(&agent, turn)),
        Some(Remote::Unsaid) => {
            refuse(Refused::Nameless);
            None
        }
    }
}

/// Somebody drives this window for the person.
pub(crate) fn is_remote() -> bool {
    REMOTE.with_borrow(Option::is_some)
}

/// A call with an agent goes on, or with Oracle.
pub(crate) fn talks_with_agents() -> bool {
    voice::active().is_some()
}

/// A teammate is talked with instead.
pub(crate) fn leave_agents() {
    voice::leave();
}

/// Runs what an agent or another device asked for, which does not say who it
/// is.
#[cfg(any(test, feature = "e2e"))]
pub(crate) fn commanded<R>(run: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    commanded_by(Remote::Unsaid, run)
}

/// Runs what `remote` asked for.
pub(crate) fn commanded_by<R>(remote: Remote, run: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    told_of(Some(remote), || {
        REFUSED.set(None);
        let done = run();
        REFUSED.take().map_or(done, |why| Err(why.said().into()))
    })
}

/// Who acts now, where that is nobody at this window.
pub(crate) fn acting() -> Option<Remote> {
    REMOTE.with_borrow(Clone::clone)
}

/// Who has something done that goes on later: whom an organization hears of,
/// and what one's own Host hears. The two can differ. A computer that another
/// organization manages is not believed that a command is the person's, and
/// gets its own word back.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Who {
    remote: Option<Remote>,
    agents: bool,
}

/// Whoever acts now, for what follows once there is an answer ([`acting_for`]).
pub(crate) fn who() -> Who {
    Who { remote: acting(), agents: by_agent::acts() }
}

/// Goes on with something for whoever asked for it.
pub(crate) fn acting_for<R>(who: Who, run: impl FnOnce() -> R) -> R {
    by_agent::acting(who.agents, || told_of(who.remote, run))
}

/// Runs something that organizations are told `by` does. None is the person
/// at this window.
fn told_of<R>(by: Option<Remote>, run: impl FnOnce() -> R) -> R {
    fn acts(remote: Option<Remote>) -> Option<Remote> {
        // What an organization is asked meanwhile is asked by the same one.
        if let Some(app) = crate::app()
            && let Ok(mut people) = app.people.try_borrow_mut()
        {
            people.acts_for(remote.clone());
        }
        REMOTE.replace(remote)
    }
    struct Before(Option<Remote>);
    impl Drop for Before {
        fn drop(&mut self) {
            acts(self.0.take());
        }
    }
    let _before = Before(acts(by));
    run()
}

/// Who a command is from, as far as the computer says it.
fn sender(app: &App, command: &Value) -> Remote {
    from(command, app.engine.borrow().says_who_commands())
}

/// `told`: the computer says of each command who it is from. An older one
/// leaves that out, and its commands count as an agent's.
fn from(command: &Value, told: bool) -> Remote {
    match command["by_agent"].as_str().filter(|agent| !agent.trim().is_empty()) {
        Some(agent) => Remote::Agent(agent.to_owned(), command["turn"].as_str().map(Turn::named).unwrap_or_default()),
        None if told && command.get("by_agent").is_some_and(Value::is_null) => Remote::Person,
        None => Remote::Unsaid,
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
pub(crate) fn field<'a>(p: &'a Value, k: &str) -> Result<&'a str, String> {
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
    let overlay = w.get_overlay();
    let sheet = if w.get_switcher_open() {
        "switcher"
    } else {
        overlay.as_str()
    };
    let menu = w.global::<crate::ChatMenu>().get_open();
    let row = w.global::<crate::RowMenu>().get_session();
    let popover = if !row.is_empty() {
        "row_menu"
    } else if !menu.is_empty() {
        "chat_menu"
    } else {
        ""
    };
    let search = match w.get_surface().as_str() {
        _ if w.get_switcher_open() => w.get_switcher_query(),
        "settings" => w.get_settings_query(),
        "artifacts" => w.global::<crate::ArtifactsLibraryBridge>().get_query(),
        "uploads" => w.global::<crate::UploadsBridge>().get_query(),
        "recordings" => w.global::<crate::RecordingsBridge>().get_query(),
        "intentions" => w.global::<crate::IntentionsBridge>().get_query(),
        _ => w.get_query(),
    };
    let panel = crate::artifact_panel::is_open(w);
    let item = if sheet == "stories" {
        crate::stories_view::active_slide()
            .map(|s| s.id)
            .unwrap_or_default()
    } else if panel {
        crate::artifact_panel::current_id()
    } else {
        match w.get_surface().as_str() {
            "recordings" | "uploads" => String::new(),
            "intentions" => engine.selected_intention_id().to_owned(),
            "dashboards" => engine.selected_dashboard_id().to_owned(),
            _ => crate::artifacts_view::selected(app).unwrap_or_default(),
        }
    };
    let playback = crate::playback::audio::snapshot(app, w);
    let mut ui = json!({"audio_playback":playback,"route":routes::current(&engine,w),"active_chat":engine.selected_session().as_str(),"active_item":item,
        "active_sheet":sheet,"dialog":overlay.as_str(),"popover":popover,"composer_text":composer::told(app),"search_query":search.as_str(),
        "theme_studio_open":sheet=="theme-studio","sidebar_open":w.get_sidebar_visible(),"artifacts_panel_open":panel,
        "visible_tabs":actions,"window_focus":crate::platform::desktop::window_focused(),"call":voice::state()});
    // This is for every agent on that computer, whoever told it what.
    if let (Some(told), Some(ui)) = (person_on_screen(app, &Remote::Unsaid), ui.as_object_mut()) {
        ui.extend(told);
    }
    let active = hosts.iter().find(|h| h["active"] == true).map(|h| &h["id"]);
    let (organizations, organization_page) = crate::org_view::commands::describe(&engine, &app.people.borrow(), w);
    json!({"device_id":device,"name":std::env::var("HOSTNAME").or_else(|_|std::env::var("COMPUTERNAME")).unwrap_or_else(|_|"Pod Desktop".into()),
        "platform":"desktop","app_version":env!("CARGO_PKG_VERSION"),"active_host_id":active,
        "active_route":routes::current(&engine,w),"active_chat":engine.selected_session().as_str(),"active_tab":w.get_surface().as_str(),
        "nav_actions":actions,"live_voice":voice::active(),"workspace":engine.panes().active_workspace(),"active_pane":engine.panes().active_pane_id(),
        "panes":panes(&engine),"hosts":hosts,"settings":settings::read(app,w),
        "organizations":organizations,"organization_page":organization_page,
        "ui":ui,"supported_actions":registry::legacy_ids()})
}

/// The chat with a teammate that is open and what is written in it, for who
/// may use this app for the person. Nobody else hears of it.
fn person_on_screen(app: &App, remote: &Remote) -> Option<serde_json::Map<String, Value>> {
    let chat = app.active_teammate()?;
    let person = app.people.borrow().person_for(&chat, remote)?;
    let written = app.engine.borrow().draft(&chat);
    json!({"active_person": person, "composer_text": written}).as_object().cloned()
}

/// The panes as the Host is told of them. Of a teammate's it hears that one
/// is there, and neither who it is with nor which organization they are in.
fn panes(engine: &Engine) -> Vec<Value> {
    let named = |content: &Content| match content {
        Content::Artifact => "artifact:panel".to_owned(),
        Content::Empty | Content::Chat(_) => content.session().to_string(),
    };
    engine.panes().pane_layout().iter()
        .map(|p| json!({"id":p.id,"kind":"leaf","session":named(&p.content),"x":p.x,"y":p.y,"width":p.width,"height":p.height}))
        .collect()
}

/// What the Host is told of the window, for a check to read.
#[cfg(feature = "e2e")]
pub(crate) fn state(app: &App, w: &AppWindow) -> Value {
    snapshot(app, w, "check")
}

/// What one comparison with the Host's copy describes, for its cost.
#[cfg(feature = "e2e")]
pub(crate) fn describe(app: &App, w: &AppWindow) -> usize {
    state(app, w).as_object().map_or(0, serde_json::Map::len)
}

/// How often the window's state is compared with what the Host was told.
/// Every comparison describes the whole window, so it is quick only while
/// a call is on, a report is under way or audio plays in the window in front,
/// and soon after someone used that window or the engine changed (`soon`).
/// Otherwise it changes little, and a command from the Host does not wait
/// for it (`wake`).
const ATTENDED: Duration = Duration::from_millis(180);
const UNATTENDED: Duration = Duration::from_secs(1);

fn pace(playing: bool, call: bool, underway: bool) -> Duration {
    if playing || call || underway { ATTENDED } else { UNATTENDED }
}

thread_local! {
    static CLOCK: RefCell<std::rc::Weak<slint::Timer>> = const { RefCell::new(std::rc::Weak::new()) };
    static REVISION: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
}

/// Compares now: the window got the keyboard, or a command waits.
pub(crate) fn wake() {
    if let Some(clock) = CLOCK.with_borrow(std::rc::Weak::upgrade) {
        clock.set_interval(Duration::from_millis(1));
    }
}

/// Input reached the window in front, or the engine changed under it: what
/// that did is compared within `ATTENDED`. More of it does not put that off.
pub(crate) fn soon() {
    if !crate::platform::desktop::window_focused() {
        return;
    }
    if let Some(clock) = CLOCK.with_borrow(std::rc::Weak::upgrade)
        && clock.interval() > ATTENDED
    {
        clock.set_interval(ATTENDED);
    }
}

/// The engine took in what the Host sent: `revision` moves with a command.
pub(crate) fn revision_seen(revision: Option<(u64, u64)>) {
    if REVISION.with(|seen| seen.replace(revision)) != revision {
        wake();
    }
}

// Keep the large, mostly static catalog out of the change detector.
fn attach_catalog(value: &mut Value, chat: bool) {
    let dialog = value["ui"]["dialog"].as_str().unwrap_or_default();
    value["commands"] = DesktopCommandRegistry::catalog(chat, dialog);
    value["updated_at_ms"] = json!(now());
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

pub(super) fn start(app: &Rc<App>, w: &AppWindow) -> Rc<slint::Timer> {
    voice::stage::wire(w);
    settings::audio(app);
    menu::sync(app, w);
    let timer = Rc::new(slint::Timer::default());
    CLOCK.set(Rc::downgrade(&timer));
    let state = Rc::new(RefCell::new(Sync::default()));
    let busy = Rc::new(Cell::new(false));
    let app = app.clone();
    timer.start(
        slint::TimerMode::Repeated,
        ATTENDED,
        move || {
            tick(&app, &state, &busy);
            let playing = crate::platform::desktop::window_focused() && state.borrow().playing();
            let next = pace(playing, voice::active().is_some(), busy.get());
            if let Some(clock) = CLOCK.with_borrow(std::rc::Weak::upgrade)
                && clock.interval() != next
            {
                clock.set_interval(next);
            }
        },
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
    /// Audio moves on by itself: its place is told every second.
    fn playing(&self) -> bool {
        self.last["ui"]["audio_playback"]["state"] == "playing"
    }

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
        // The state includes the entire command catalog. Coalesce the running
        // playhead to whole seconds here. Command receipts keep subsecond precision.
        let playback = &mut value["ui"]["audio_playback"];
        if playback["state"] == "playing"
            && let Some(pos) = playback["position_sec"].as_f64()
        {
            playback["position_sec"] = json!(pos.floor());
        }
        let pull = self.scope != Some(scope) || reconnect || heartbeat;
        let dirty = pull || value != self.last;
        if !dirty {
            return None;
        }
        if changed {
            let (base, token) = app.engine.borrow().endpoint()?;
            self.channel = Channel::new(base, &token)
                .ok()
                .map(|net| net.with_v2(app.engine.borrow().control_v2()));
        }
        let net = self.channel.clone()?;
        self.last = value.clone();
        self.scope = Some(scope);
        attach_catalog(&mut value, composer::chat(app).is_some());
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
    voice::retire(app.engine.borrow().call_generation());
    voice::stage::sync(app,&w);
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
        // A hidden window's lists wait; a command may read them.
        if !commands.is_empty() {
            app.catch_up();
        }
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
                // Null where the command is the user's own, and only there. A
                // Host that does not say whose it is may pass on an agent's.
                let agents = command.get("by_agent") != Some(&Value::Null);
                if agents {
                    crate::quick_summon::agent_begins(w);
                }
                let done = DesktopCommandRegistry::remote(app, w, &self.net, &command, self.generation);
                let err = json!(by_agent::acting_through(agents, done).await.err());
                if agents {
                    crate::quick_summon::agent_is_done(w);
                }
                remember(app, &key, &err);
                err
            };
            crate::pump_now(app);
            let mut updated = snapshot(app, w, &self.device);
            attach_catalog(&mut updated, composer::chat(app).is_some());
            let told = DesktopCommandRegistry::outcome(app, &command).filter(|_| error.is_null());
            let result = if command["action"] == "audio.status" && error.is_null() {
                updated["ui"]["audio_playback"].clone()
            } else {
                let mut told = told.unwrap_or_else(|| json!({}));
                // An agent that was asked for something may see what it does
                // there. That goes to this agent, and to no other.
                if updated["ui"]["active_person"].is_null()
                    && let Some(seen) = person_on_screen(app, &sender(app, &command))
                {
                    told["ui"] = Value::Object(seen);
                }
                told
            };
            let receipt = json!({"device_id":self.device,"status":if error.is_null(){"applied"}else{"failed"},"result":result,"error":error,"state":updated});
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

async fn legacy(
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
        "call.start" | "oracle.start" | "call.end" | "oracle.stop" | "call.add_agent"
        | "call.remove_agent" => voice::execute(app, net, c, generation).await,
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

#[cfg(test)]
mod tests {
    use super::{ATTENDED, Cell, Refused, Remote, Turn, UNATTENDED, acting, acting_for, at_their_word, by_agent, commanded, commanded_by, from, pace, refuse, who};
    use serde_json::json;

    #[test]
    fn a_command_says_who_it_is_from_as_far_as_its_computer_knows() {
        let agent = |turn| Remote::Agent("agent-alice".into(), turn);
        for told in [true, false] {
            for (word, turn) in [("owner", Turn::Owner), ("other", Turn::Other), ("person", Turn::Person), ("soon", Turn::Person)] {
                assert_eq!(from(&json!({"by_agent": "agent-alice", "turn": word}), told), agent(turn), "{word}");
            }
            assert_eq!(from(&json!({"by_agent": "agent-alice"}), told), agent(Turn::Person), "it may have been somebody else's words");
            // That the person asked for it is said of an agent, or of nobody.
            for nobody in [json!({}), json!({"turn": "owner"}), json!({"by_agent": "", "turn": "owner"}), json!({"by_agent": " ", "turn": "owner"})] {
                assert_eq!(from(&nobody, told), Remote::Unsaid, "{nobody}");
            }
        }
        // Only a computer that says it of every command can say that one is
        // the person's own.
        let own = json!({"by_agent": null, "turn": null});
        assert_eq!((from(&own, true), from(&own, false)), (Remote::Person, Remote::Unsaid));
    }

    /// They may be at another device, or have an agent do it for them.
    #[test]
    fn what_the_person_asks_for_is_done() {
        let agent = |turn| Remote::Agent("agent-alice".into(), turn);
        let asks = |by| commanded_by(by, || Ok(at_their_word()));
        assert!(at_their_word());
        assert_eq!((asks(Remote::Person), asks(agent(Turn::Owner))), (Ok(true), Ok(true)));
        for (by, why) in [(agent(Turn::Other), Refused::AskThem), (agent(Turn::Person), Refused::AskThem), (Remote::Unsaid, Refused::Nameless)] {
            assert_eq!(asks(by.clone()), Err(why.said().to_owned()), "{by:?}");
        }
    }

    /// An answer comes later, and the person does other things meanwhile.
    #[test]
    fn what_follows_is_done_for_whoever_asked() {
        let agent = Remote::Agent("agent-alice".into(), Turn::Other);
        let now = || (acting(), by_agent::acts());
        let by = by_agent::acting(true, || commanded_by(agent.clone(), || Ok(who()))).unwrap();
        assert_eq!(now(), (None, false));
        assert_eq!(acting_for(by.clone(), now), (Some(agent), true));
        assert!(!acting_for(by, at_their_word));
        // A computer that is not believed gets its own word back.
        let unheard = commanded_by(Remote::Unsaid, || Ok(who())).unwrap();
        assert_eq!(acting_for(unheard, now), (Some(Remote::Unsaid), false));
        // What the person began stays theirs, whatever an agent does meanwhile.
        let person = who();
        assert_eq!(by_agent::acting(true, || commanded(|| Ok(acting_for(person, now)))), Ok((None, false)));
        assert_eq!(now(), (None, false));
    }

    #[test]
    fn whoever_asks_for_what_only_the_person_may_do_is_told() {
        let sent = Cell::new(0);
        let send = || {
            if at_their_word() {
                sent.set(sent.get() + 1);
            }
            Ok(())
        };
        assert_eq!((send(), sent.get()), (Ok(()), 1));
        let answer = commanded(send).unwrap_err();
        assert!(answer.contains("only the person"), "{answer}");
        assert_eq!(sent.get(), 1);
        // Neither the next command nor the person is blamed for it.
        assert_eq!(commanded(|| Ok(7)), Ok(7));
        assert_eq!((send(), sent.get()), (Ok(()), 2));
        assert_eq!(commanded(|| Err::<(), _>("empty draft".to_owned())), Err("empty draft".into()));
        // Not that something was missing, when that is why.
        let failed = commanded(|| if at_their_word() { Ok(()) } else { Err("talk unavailable".to_owned()) }).unwrap_err();
        assert!(failed.contains("only the person"), "{failed}");
    }

    /// It can get it done with them, unless it asked for more than that.
    #[test]
    fn an_agent_hears_that_a_yes_is_all_that_is_missing() {
        let refused = |reasons: &[Refused]| commanded(|| { reasons.iter().for_each(|why| refuse(*why)); Ok(()) }).unwrap_err();
        assert!(refused(&[Refused::AskThem]).contains("once they said yes"));
        // What no yes helps with is said before that.
        let reasons = [Refused::AskThem, Refused::Unheard, Refused::Nameless, Refused::Theirs];
        for (at, why) in reasons.into_iter().enumerate() {
            let alone = refused(&[why]);
            assert!(alone.starts_with("only the person at this computer can do that"), "{alone}");
            for other in &reasons[..at] {
                assert_eq!((refused(&[*other, why]), refused(&[why, *other])), (alone.clone(), alone.clone()));
                assert_ne!(refused(&[*other]), alone);
            }
        }
    }

    #[test]
    fn the_window_is_described_often_only_while_it_changes_by_itself() {
        assert_eq!(pace(false, false, false), UNATTENDED);
        for attended in [(true, false, false), (false, true, false), (false, false, true)] {
            assert_eq!(pace(attended.0, attended.1, attended.2), ATTENDED, "{attended:?}");
        }
    }
}
