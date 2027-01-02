//! One inventory for keyboard/menu actions, Slint callbacks and Host commands.
use super::{bindings::CALLBACKS, *};
use std::any::Any;
pub(crate) struct DesktopCommandRegistry;

pub(super) enum Input<'a> {
    Native(Box<dyn Any>),
    Shortcut(&'a Rc<App>, &'a AppWindow, &'a str),
    Remote(&'a Rc<App>, &'a AppWindow, &'a Value),
}

macro_rules! commands {
    ($($variant:ident $id:literal $schema:literal;)*) => {
        #[derive(Debug,Clone,Copy,PartialEq,Eq)]
        pub(crate) enum DesktopCommand { Callback(usize), Shortcut, $($variant,)* }
        const DEFINITIONS:&[(DesktopCommand,&str,&str)]=&[
            $((DesktopCommand::$variant,$id,$schema),)*
        ];
    }
}
commands! {
    SettingSet "setting.set" "key,value:any";
    SettingPatch "setting.patch" "patch:object";
    HostAdd "host.add" "url,name?,pairing_code?,token?,activate?:boolean";
    HostSwitch "host.switch" "host_id?,name?";
    HostEdit "host.edit" "host_id,name?,url?";
    HostRemove "host.remove" "host_id?,name?";
    MenuSet "menubar.set" "tabs:array,pinned_dashboards?:array";
    MenuAdd "menubar.add" "tab,index?:integer";
    MenuRemove "menubar.remove" "tab";
    MenuReorder "menubar.reorder" "tabs:array";
    MenuPin "menubar.pin_dashboard" "dashboard_id";
    MenuUnpin "menubar.unpin_dashboard" "dashboard_id";
    NavOpen "nav.open" "route";
    ChatOpen "chat.open" "session,host_id?";
    AudioMute "audio.mute" "";
    AudioUnmute "audio.unmute" "";
    OracleStart "oracle.start" "fresh?:boolean,contact?";
    OracleStop "oracle.stop" "";
    CallStart "call.start" "session";
    CallEnd "call.end" "";
    SheetDismiss "sheet.dismiss" "";
    PresetApply "preset.apply" "settings?:object,route?,host_id?";
    Refresh "state.refresh" "";
    Back "nav.back" "";
    UploadsOpen "uploads.open" "";
    OpenUploads "open.uploads" "";
    UploadsRefresh "uploads.refresh" "";
    UploadsDelete "uploads.delete" "id";
    ClipOpen "recording.open" "";
    ClipStart "recording.start" "";
    ClipPause "recording.pause" "";
    ClipResume "recording.resume" "";
    ClipStopSave "recording.stop_save" "";
    ClipDiscard "recording.discard" "";
    ClipSearch "recording.search" "query";
    ClipNotes "recording.notes" "id,notes";
    ClipTags "recording.tags" "id,tags:array";
    ClipPlay "recording.play" "id";
    ClipSeek "recording.seek" "position_sec:number";
    ClipRename "recording.rename" "id,title";
    ClipDelete "recording.delete" "id";
    ClipSendToAgent "recording.send_to_agent" "id";

    PlayArtifact "audio.play_artifact" "id,position_sec?:number,chapter_index?:integer,speed?:number,open_player?:boolean";
    AudioPause "audio.pause" "";
    AudioResume "audio.resume" "";
    AudioStop "audio.stop" "";
    AudioSeek "audio.seek" "position_sec?:number,delta_sec?:number";
    AudioChapter "audio.chapter" "index?:integer,delta?:integer";
    AudioStatus "audio.status" "";
    Section "nav.settings_section" "section";
    Search "nav.search_open" "query?";
    SearchClose "nav.search_close" "";
    Artifact "open.artifact" "id";
    Decision "open.decision" "id";
    Story "open.story" "id";
    Dashboard "open.dashboard" "id";
    Media "open.media" "id";
    Goal "open.goal" "id";
    New "chat.new" "name?,backend?,model?,cwd?,persona?";
    Pin "chat.pin" "session?";
    Unpin "chat.unpin" "session?";
    Snooze "chat.snooze" "session?,duration?";
    Wake "chat.unsnooze" "session?";
    Mute "chat.mute" "session?";
    Unmute "chat.unmute" "session?";
    Archive "chat.archive" "session?";
    Restore "chat.unarchive" "session?";
    Scroll "chat.scroll_to" "message_id";
    Filter "chat.filter" "query";
    Work "chat.toggle_work_details" "";
    Set "composer.set" "text";
    Append "composer.append" "text";
    Clear "composer.clear" "";
    Send "composer.send" "text?";
    Stop "composer.stop_generation" "";
    Record "composer.dictation_start" "";
    Finish "composer.dictation_stop" "";
    MicOff "call.mute" "";
    MicOn "call.unmute" "";
    Speaker "call.speaker_toggle" "";
    Add "call.add_agent" "session";
    Remove "call.remove_agent" "session";
    Hold "call.hold_agent" "session";
    Resume "call.resume_agent" "session";
    Switch "call.switch_agent" "session";
    StudioOpen "theme_studio.open" "theme_id?";
    StudioClose "theme_studio.close" "";
    Token "theme_studio.set_token" "key,value:any";
    Preview "theme_studio.preview" "source?";
    Save "theme_studio.save" "name?";
    Reset "theme_studio.reset" "";
    Delete "theme_studio.delete" "theme_id";
    Resolve "decision.resolve" "id,option_id?,custom_text?";
    Dismiss "decision.dismiss" "id";
    Next "story.next" "";
    Prev "story.prev" "";
    Close "story.close" "";
    Artifacts "panel.artifacts_toggle" "";
    Sidebar "panel.sidebar_toggle" "";
    Inspector "panel.inspector_toggle" "";
    Window "window.new" "";
    Focus "window.focus" "";
    Pointer "window.pointer" "x:number,y:number,phase?,button?";
    Key "window.key" "text,phase?";
    Quit "app.quit" "";
    TrayMute "app.tray_mute" "muted:boolean";
    Check "app.check_update" "";
    Apply "app.apply_update" "";
    Reload "app.reload" "";
    Copy "app.copy_diagnostics" "";
    Account "account.switch" "provider,profile";
    OrgSwitch "org.switch" "org_id,origin?";
    OrgJoin "org.join" "link";
    OrgShareArtifact "org.share_artifact" "org_id,title,content,summary?,content_type?,scope?,origin?";
    OrgAccount "org.account.open" "";
    OrgProfile "org.profile.set" "org_id,name?,bio?,origin?";
    OrgDirectOpen "org.dm.open" "org_id,user_id,origin?";
    OrgDirectSend "org.dm.send" "org_id,user_id,text,origin?";
    OrgCallStart "org.call.start" "org_id,user_id,video?:boolean,origin?";
    OrgCallAnswer "org.call.answer" "camera?:boolean";
    OrgCallDecline "org.call.decline" "";
    OrgCallEnd "org.call.end" "";
    OrgCallConsent "org.call.consent" "answer";
}

pub(super) fn legacy_ids() -> Vec<&'static str> {
    DEFINITIONS
        .iter()
        .take_while(|r| r.0 != DesktopCommand::Back)
        .map(|r| r.1)
        .collect()
}

fn schema(fields: &str) -> Value {
    let mut properties = json!({});
    let mut required = Vec::new();
    for field in fields.split(',').filter(|s| !s.is_empty()) {
        let (key, ty) = field.split_once(':').unwrap_or((field, "string"));
        if !key.ends_with('?') {
            required.push(key)
        }
        properties[key.trim_end_matches('?')] = match ty {
            "any" => json!({}),
            "array" => json!({"type":"array","items":{"type":"string"}}),
            "MessageBlock" => schema("message_id,index:integer"),
            "ModuleJanitorDraft" => schema(
                "hook:integer,tier:integer,debounce,interval,idle,model,effort,default_tier:integer,prompt,active:boolean",
            ),
            _ => json!({"type":ty}),
        };
    }
    json!({"type":"object","properties":properties,"required":required})
}

fn callback_schema(args: &str) -> Value {
    schema(
        &args
            .split(',')
            .filter(|s| *s != "-")
            .enumerate()
            .map(|(i, ty)| {
                let kind = match ty {
                    "int" => "integer",
                    "bool" => "boolean",
                    "length" | "float" => "number",
                    other => other,
                };
                format!("arg{i}:{kind}")
            })
            .collect::<Vec<_>>()
            .join(","),
    )
}

fn command_schema(cmd: DesktopCommand, fields: &str) -> Value {
    let mut result = schema(fields);
    let props = &mut result["properties"];
    match cmd {
        DesktopCommand::PlayArtifact => {
            props["position_sec"]["minimum"] = json!(0);
            props["chapter_index"]["minimum"] = json!(0);
            props["speed"]["exclusiveMinimum"] = json!(0);
        }
        DesktopCommand::AudioSeek => {
            props["position_sec"]["minimum"] = json!(0);
            result["oneOf"] = json!([{"required":["position_sec"]},{"required":["delta_sec"]}]);
        }
        DesktopCommand::AudioChapter => {
            props["index"]["minimum"] = json!(0);
            props["delta"]["enum"] = json!([-1, 1]);
            result["oneOf"] = json!([{"required":["index"]},{"required":["delta"]}]);
        }
        _ => {}
    }
    result
}

fn description(id: &str) -> String {
    match id {
        "audio.play_artifact" => "Play a published audio artifact or podcast. Opens the player unless open_player is false. Position is absolute within the selected chapter file.".into(),
        "uploads.delete" => "Request confirmation to permanently delete an upload by ID.".into(),
        "audio.chapter" => "Go to a zero-based chapter index or step one chapter forward or back.".into(),
        "audio.seek" => "Seek to an absolute position or move by a signed number of seconds.".into(),
        "audio.status" => "Read current artifact playback, position, speed and chapter.".into(),
        "window.pointer" => {
            "Dispatch a click, press, move or release at logical x,y. Button defaults to left."
                .into()
        }
        "window.key" => {
            "Dispatch text to the focused control. Phase is tap, press or release.".into()
        }
        "window.new" => "Launch a new Desktop process".into(),
        "app.reload" => "Refresh the current surface".into(),
        "panel.inspector_toggle" => "Toggle the active agent profile".into(),
        "chat.scroll_to" => "Reveal a message ID, top or bottom".into(),
        "setting.set" => {
            let families = beauty_compiler::generate::BUNDLED_FAMILIES.iter()
                .map(|&(family, _)| family).collect::<Vec<_>>().join(", ");
            format!("Set a preference. For appearance.font (current theme) or desktop.preferences.codefont (global), use an installed family or a bundled font such as {families}.")
        }
        "theme_studio.delete" => "Delete the custom theme slot".into(),
        "theme_studio.set_token" => "Edit an existing dotted path in the Studio draft".into(),
        "call.add_agent" => "Join another agent on an independent voice stream".into(),
        "call.switch_agent" => "Resume one agent and hold the other voice streams".into(),
        "org.switch" => "Show another organization the member belongs to. State lists them as organizations. The origin tells two with the same ID apart.".into(),
        "org.join" => "Fill in an invitation link on the Organization page, which says where it leads. ui.org.submit_join joins. Where calls become text there, the first press shows what a yes means: agreement in organization_page has the words for the member, and the second press agrees to them.".into(),
        "org.share_artifact" => "Share a document with the organization on screen. Scope is org (default), private or group:<slug>. The outcome is in organization_page. For the person at this computer, and for agents that they let share for them.".into(),
        "org.account.open" => "Open the member's own page: their picture, their name and their organizations.".into(),
        "org.profile.set" => "Change what the member is called in one organization, or the few words about them. The outcome is in the profile of that organization in organizations. For the person at this computer, and for agents that they let use this app.".into(),
        "org.dm.open" => "Show the chat with a teammate. The teammate hears nothing of it.".into(),
        "org.dm.send" => "Put text in the chat with a teammate, below what is written there. It stays a draft for the member to send, unless they let their agents send messages for them. The receipt says which.".into(),
        "org.call.start" => "Call a teammate. For the person at this computer, and for agents that they let make and take calls.".into(),
        "org.call.answer" => "Take the call of whoever rings first. For the person at this computer, and for agents that they let make and take calls.".into(),
        "org.call.decline" => "Decline the call of whoever rings first. For the person at this computer, and for agents that they let make and take calls.".into(),
        "org.call.end" => "Hang up the call with a teammate. For the person at this computer, and for agents that they let make and take calls.".into(),
        "org.call.consent" => "Say whether a call is transcribed: yes, where the call asks, no or withdraw. For the person at this computer, and for agents that they let use this app. A yes takes their own word.".into(),
        _ => id.replace(['.', '_'], " "),
    }
}
fn inventory() -> Vec<(DesktopCommand, Value)> {
    let mut rows = Vec::new();
    let mut push = |cmd, id: &str, description: String, params: Value| {
        let category = id.trim_start_matches("ui.").split('.').next().unwrap();
        rows.push((
            cmd,
            json!({"id":id,"category":category,"description":description,"params_schema":params}),
        ));
    };
    for &(cmd, id, params) in DEFINITIONS {
        push(cmd, id, description(id), command_schema(cmd, params));
    }
    for (index, &(id, label, args)) in CALLBACKS.iter().enumerate() {
        push(
            DesktopCommand::Callback(index),
            id,
            label.into(),
            callback_schema(args),
        );
    }
    push(
        DesktopCommand::Shortcut,
        "desktop.run",
        "Run a Desktop menu or shortcut action by name".into(),
        schema("action"),
    );
    for (action, label) in crate::keymap::actions() {
        push(
            DesktopCommand::Shortcut,
            &format!("shortcut.{action}"),
            label,
            schema(""),
        );
    }
    for route in include_str!("forwarding.txt").lines() {
        let (source, target) = route.rsplit_once(' ').unwrap();
        let (_, descriptor) = rows
            .iter_mut()
            .find(|(_, v)| v["id"] == target)
            .expect("unregistered component route");
        if descriptor["component_callbacks"].is_null() {
            descriptor["component_callbacks"] = json!([])
        }
        descriptor["component_callbacks"]
            .as_array_mut()
            .unwrap()
            .push(json!(source.split_whitespace().next().unwrap()));
    }
    rows
}
thread_local! {
    static COMMANDS:Vec<(DesktopCommand,Value)>=inventory();
}

fn disabled(cmd: DesktopCommand, chat: bool, overlay: &str) -> Option<&'static str> {
    use DesktopCommand::*;
    match cmd {
        AudioPause | AudioResume | AudioSeek | AudioChapter
            if !crate::playback::audio::active() =>
        {
            Some("no active audio")
        }
        Callback(i) if !bindings::bound(i) => Some("window unavailable"),
        Set | Append | Clear | Send | Stop | Record | Work | Scroll if !chat => Some("open a chat"),
        StudioClose | Token | Preview | Save | Reset if overlay != "theme-studio" => {
            Some("open Theme Studio")
        }
        Next | Prev | Close if overlay != "stories" => Some("open a story"),
        MicOff | MicOn | Speaker | Add | Remove | Hold | Resume | Switch
            if voice::active() != Some("call") =>
        {
            Some("start a call")
        }
        Account => Some("provider profiles unavailable on Desktop"),
        OrgSwitch | OrgJoin | OrgShareArtifact | OrgAccount | OrgProfile | OrgDirectOpen | OrgDirectSend | OrgCallStart
            | OrgCallAnswer | OrgCallDecline | OrgCallEnd | OrgCallConsent
            if !crate::app().is_some_and(|app| app.features.borrow().is_command_allowed("organization")) =>
        {
            Some("organization unavailable")
        }
        Check | Apply if crate::app_update::row(false).is_none() => {
            Some("no built-in updater on this platform")
        }
        _ => None,
    }
}

impl DesktopCommandRegistry {
    pub(super) fn catalog(chat: bool, overlay: &str) -> Value {
        COMMANDS.with(|rows| {
            Value::Array(
                rows.iter()
                    .map(|(cmd, entry)| {
                        let mut row = entry.clone();
                        let why = disabled(*cmd, chat, overlay);
                        row["available"] = json!(why.is_none());
                        if let Some(reason) = why {
                            row["disabled_reason"] = json!(reason)
                        }
                        row
                    })
                    .collect(),
            )
        })
    }
    pub(crate) fn recording(action: &str, params: Value) -> Result<(), String> {
        Self::named(&format!("recording.{action}"), params)
    }

    pub(crate) fn named(id: &str, params: Value) -> Result<(), String> {
        Self::tray(Self::find(id)?, params)
    }

    /// The command with this name: one of the product's own, a button's or a
    /// shortcut.
    fn find(id: &str) -> Result<DesktopCommand, String> {
        COMMANDS.with(|rows| rows.iter().find(|(_, v)| v["id"] == id).map(|r| r.0)).ok_or_else(|| "unknown command".into())
    }

    pub(crate) fn tray(cmd: DesktopCommand, params: Value) -> Result<(), String> {
        let (Some(app), Some(w)) = (crate::app(), crate::window()) else {
            return Err("window unavailable".into());
        };
        Self::execute(cmd, Input::Remote(&app, &w, &params)).map(drop)
    }

    pub(crate) fn shortcut(app: &Rc<App>, w: &AppWindow, action: &str) -> bool {
        Self::execute(DesktopCommand::Shortcut, Input::Shortcut(app, w, action)).is_ok()
    }

    /// What came of a command, where its receipt says more than that it was
    /// done.
    pub(super) fn outcome(app: &Rc<App>, c: &Value) -> Option<Value> {
        let command = Self::find(c["action"].as_str()?).ok()?;
        super::acting_for(Some(super::sender(app, c)), || crate::org_view::commands::outcome(command, app, &c["params"]))
    }

    pub(super) async fn remote(
        app: &Rc<App>,
        w: &AppWindow,
        net: &Channel,
        c: &Value,
        generation: u64,
    ) -> Result<(), String> {
        let id = field(c, "action")?;
        let cmd = Self::find(id)?;
        if let Some(reason) = disabled(cmd, super::composer::chat(app).is_some(), &w.get_overlay()) {
            return Err(reason.into());
        }
        let params = &c["params"];
        if cmd == DesktopCommand::PlayArtifact {
            let artifact = field(params, "id")?;
            if app.engine.borrow().artifact_row(artifact).is_none() {
                app.engine.borrow_mut().request_playback_artifact(artifact);
                while app.engine.borrow().playback_artifact_pending(artifact) {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    slint::Timer::single_shot(Duration::from_millis(50), move || {
                        let _ = tx.send(());
                    });
                    rx.await.map_err(|_| "artifact lookup interrupted")?;
                    if !current(app, generation) {
                        return Err("Host changed".into());
                    }
                }
            }
        }
        let input = if let Some(action) = id.strip_prefix("shortcut.") {
            Input::Shortcut(app, w, action)
        } else {
            Input::Remote(app, w, params)
        };
        if super::commanded_by(super::sender(app, c), || Self::execute(cmd, input))?.is_none() {
            super::legacy(app, w, net, c, generation).await?
        }
        Ok(())
    }

    // Only the Host/settings transactions need the asynchronous continuation.
    pub(super) fn execute(cmd: DesktopCommand, input: Input<'_>) -> Result<Option<Value>, String> {
        use DesktopCommand::*;
        match (cmd, input) {
            (Callback(i), args) => bindings::invoke(i, args).map(Some),
            (Shortcut, Input::Shortcut(app, w, action)) => {
                crate::commands::dispatch::run(app, w, action)
                    .then_some(Some(Value::Null))
                    .ok_or_else(|| "action unavailable".into())
            }
            (Shortcut, Input::Remote(app, w, p)) => {
                Self::execute(cmd, Input::Shortcut(app, w, field(p, "action")?))
            }
            (
                SettingSet | SettingPatch | HostAdd | HostSwitch | HostEdit | HostRemove | MenuSet
                | MenuAdd | MenuRemove | MenuReorder | MenuPin | MenuUnpin | NavOpen | ChatOpen
                | AudioMute | AudioUnmute | OracleStart | OracleStop | CallStart | CallEnd
                | SheetDismiss | PresetApply | Refresh | Add | Remove,
                Input::Remote(..),
            ) => Ok(None),
            (_, Input::Remote(app, w, p)) => {
                super::actions::apply(cmd, app, w, p).map(|()| Some(Value::Null))
            }
            _ => unreachable!("typed input mismatch"),
        }
    }
}

#[cfg(test)]
#[path = "../../../beauty-compiler/tests/desktop_commands.rs"]
mod coverage;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn actual_upload_contains_every_command_and_component_target() {
        let mut state = json!({"active_chat":"nova","ui":{"dialog":""}});
        attach_catalog(&mut state, true);
        let mut ids = HashSet::new();
        for entry in state["commands"].as_array().unwrap() {
            let id = entry["id"].as_str().unwrap();
            assert!(ids.insert(id), "duplicate command {id}");
            assert_eq!(entry["params_schema"]["type"], "object", "{id}");
            assert!(entry["available"].is_boolean());
            if id == "audio.play_artifact" {
                assert_eq!(entry["params_schema"]["properties"]["open_player"]["type"], "boolean");
                assert_eq!(entry["params_schema"]["required"], json!(["id"]));
            }
            for field in ["category", "description"] {
                assert!(
                    !entry[field].as_str().unwrap().is_empty(),
                    "{id} missing {field}"
                );
            }
        }
        let recording_actions: HashSet<_> = ids.iter().filter_map(|id| id.strip_prefix("recording.")).collect();
        assert_eq!(recording_actions, HashSet::from([
            "open", "start", "pause", "resume", "stop_save", "discard", "search",
            "play", "seek", "rename", "notes", "tags", "delete", "send_to_agent",
        ]));
        assert_eq!(legacy_ids().len(), 23);
        for &(cmd, id, _) in DEFINITIONS {
            assert!(ids.contains(id), "{cmd:?} not exported");
        }
        for &(id, _, _) in CALLBACKS {
            assert!(ids.contains(id), "missing {id}")
        }
        for (action, _) in crate::keymap::actions() {
            assert!(ids.contains(format!("shortcut.{action}").as_str()))
        }
        for route in include_str!("forwarding.txt").lines() {
            let (_, id) = route.rsplit_once(' ').unwrap();
            assert!(ids.contains(id), "unregistered component route {route}");
        }
    }
}
