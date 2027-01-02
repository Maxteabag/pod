//! Doing what the model decided, unchanged, inside the limits that are not the model's to move.
//!
//! What can be taken back is done at once and leaves its way back in the receipt. Everything
//! else waits for the user's tap, whatever the model says; the model can ask for a tap where the
//! Host needs none, never the other way round. A command the Host does not know waits too,
//! unless the app that has it says in its catalogue that it is `reversible`.
use super::book::{Action, Status, Undo};
use crate::bound_privacy::{LeftOut, Reader};
use crate::edge::App;
use crate::features::janitor_defaults;
use crate::fleet::{AgentRecord, ArchivedBy};
use clarp_actor::TurnFate;
use clarp_kernel::control::{Control, USER};
use clarp_kernel::conversation::Message;
use clarp_protocol::requests::SendRequest;
use serde_json::{Value, json};

/// How long a phone is waited for before its command counts as queued.
const PHONE_ANSWERS_WITHIN_MS: u64 = 5_000;
const NOT_BY_HAND: &str = "an agent paired this app or is using it: answer the card itself";
const ACTOR: &str = "live-agent";

pub(super) const MESSAGE: &str = "agent.message";
pub(super) const CREATE: &str = "agent.create";
/// An app's own way of making an agent. It does not say which one it made, so there would be no
/// way back: the Host makes the agent instead.
pub(super) const NEW_CHAT: &str = "chat.new";
pub(super) const NOTE: &str = "lockdown.note_add";
pub(super) const NOTE_EDIT: &str = "lockdown.note_edit";
const MESSAGE_BACK: &str = "agent.message_withdraw";
const CREATE_BACK: &str = "agent.put_away";
const NOTE_BACK: &str = "lockdown.note_delete";
/// What the Host does itself. Each can be taken back.
pub(super) const OWN: [&str; 5] = [MESSAGE, CREATE, NEW_CHAT, NOTE, NOTE_EDIT];

pub(super) const CANNOT_BE_UNDONE: &str = "cannot_be_undone";

/// Commands that wait for a tap whatever anybody says of them: what deletes, what changes which
/// computers the app knows, sends to others, approves, spends or changes a Lockdown.
fn always_asks(action: &str) -> bool {
    // These edit shortcuts or unsent text. None deletes content or sends it.
    if matches!(
        action,
        "menubar.remove" | "recording.send_search" | "recording.send_note"
    ) {
        return false;
    }
    let family = action.split('.').next().unwrap_or_default();
    matches!(family, "lockdown" | "host" | "decision")
        || matches!(
            action,
            "pod_provider.connect_oauth"
                | "pod_provider.top_up_sandbox"
                | "agent.prompt"
                | "call.start"
                | "call.add_agent"
                | "oracle.start"
                | "recording.dismiss"
                | "recording.agent_confirm"
                | "composer.dictation_stop"
        )
        || action.split(['.', '_']).any(|word| {
            matches!(
                word,
                "delete"
                    | "remove"
                    | "discard"
                    | "erase"
                    | "reset"
                    | "pay"
                    | "purchase"
                    | "buy"
                    | "spend"
                    | "charge"
                    | "send"
            )
        })
}

/// Whether an action answers a card. The user's yes to it is the answer, and the app gives it as
/// theirs. Whatever else they say yes to stays the Live Agent's: it wrote the words.
fn answers_a_card(action: &str) -> bool {
    matches!(action, "decision.resolve" | "decision.dismiss")
}

fn declared_reversible(action: &str, phone: &Value) -> bool {
    phone["commands"].as_array().is_some_and(|commands| {
        commands
            .iter()
            .any(|command| command["id"] == action && command["reversible"] == true)
    })
}

/// A setting as the phone reports it now, by its dotted path.
fn setting<'a>(phone: &'a Value, key: &str) -> Option<&'a Value> {
    let settings = &phone["settings"];
    settings
        .get(key)
        .or_else(|| key.split('.').try_fold(settings, |at, part| at.get(part)))
        .filter(|value| !value.is_null())
}

/// The app's setting that decides whether agents are heard.
const MUTED: &str = "voice.muted";

/// Whether the answer to a message is heard: the phone says that it is not muted.
fn heard_aloud(phone: &Value) -> bool {
    setting(phone, MUTED) == Some(&Value::Bool(false))
}

/// Whether an action decides if agents are heard from then on.
pub(super) fn mutes_or_unmutes(action: &str, params: &Value) -> bool {
    matches!(action, "audio.mute" | "audio.unmute")
        || (action == "setting.set" && params["key"] == MUTED)
        || (action == "setting.patch"
            && (params["patch"].get(MUTED).is_some()
                || params["patch"]["voice"].get("muted").is_some()))
}

/// What an agent that is heard is told of when: the user goes on talking, and its voice gets
/// only the pauses. How it says it, and what it leaves for the screen, is its own.
const HEARD_IN_PAUSES: &str = "I am still recording and talking, and hear you only in my pauses, \
     which are under three seconds. Say aloud one short sentence and nothing before it, naming \
     first what it is about. Everything else goes in the written part, which I read on the screen.";

/// The phone flattens one level of grouped preferences alongside dotted keys.
/// Refuse the whole patch if even one write is ambiguous, protected or unknown.
fn previous_patch(params: &Value, phone: &Value) -> Option<Value> {
    let mut before = serde_json::Map::new();
    let mut remember = |key: &str| {
        if key.split('.').any(|part| part.trim().is_empty()) || always_asks(key) {
            return None;
        }
        let value = setting(phone, key)?;
        if value.is_object() || before.insert(key.to_owned(), value.clone()).is_some() {
            return None;
        }
        Some(())
    };
    for (key, value) in params["patch"].as_object()? {
        if let Some(fields) = value.as_object() {
            for field in fields.keys() {
                remember(&format!("{key}.{field}"))?;
            }
        } else {
            remember(key)?;
        }
    }
    // Changing pins also changes tab order. A custom preset needs its module list.
    for (key, companion) in [
        ("menubar.pinned_dashboards", "menubar.tabs"),
        ("features.preset", "features.enabled"),
    ] {
        if before.contains_key(key) && !before.contains_key(companion) {
            before.insert(companion.into(), setting(phone, companion)?.clone());
        }
    }
    (!before.is_empty()).then_some(Value::Object(before))
}

pub(super) fn draft_edit(action: &str) -> bool {
    matches!(
        action,
        "composer.set" | "composer.append" | "composer.clear"
    )
}

/// How a phone's command is taken back, as the phone is now. `None`: it cannot be, or nobody has
/// said how. `Some(None)`: an immediate action without a known inverse.
fn way_back(action: &str, params: &Value, phone: &Value) -> Option<Option<Undo>> {
    let to = |what: &str, params: Value| {
        Some(Some(Undo {
            what: what.to_owned(),
            params,
        }))
    };
    let playing = &phone["ui"]["audio_playback"];
    match action {
        "setting.set" => {
            let key = params["key"].as_str()?;
            if always_asks(key) {
                return None;
            }
            to(
                "setting.set",
                json!({"key": key, "value": setting(phone, key)?}),
            )
        }
        "setting.patch" => to(action, json!({"patch": previous_patch(params, phone)?})),
        "menubar.set"
        | "menubar.add"
        | "menubar.remove"
        | "menubar.reorder"
        | "menubar.pin_dashboard"
        | "menubar.unpin_dashboard" => {
            let tabs = setting(phone, "menubar.tabs")?.as_array()?;
            let pins = setting(phone, "menubar.pinned_dashboards")?.as_array()?;
            if tabs.is_empty() || !tabs.iter().chain(pins).all(Value::is_string) {
                return None;
            }
            to(
                "menubar.set",
                json!({"tabs": tabs, "pinned_dashboards": pins}),
            )
        }
        // Closing its sheet would leave the video playing.
        "open.video" => to("audio.stop", json!({})),
        "open.artifact" | "open.dashboard" | "open.story" | "open.media" | "open.decision"
        | "open.goal" => to("sheet.dismiss", json!({})),
        "nav.open" | "chat.open" => {
            let before = [&phone["ui"]["route"], &phone["active_route"]];
            match before.into_iter().find_map(Value::as_str) {
                Some(route) => to("nav.open", json!({"route": route})),
                None => Some(None),
            }
        }
        "theme_studio.open" | "theme_studio.preview" => to("theme_studio.close", json!({})),
        "audio.play_artifact" => to("audio.stop", json!({})),
        "audio.pause" => to("audio.resume", json!({})),
        "audio.resume" => to("audio.pause", json!({})),
        "audio.mute" => to("audio.unmute", json!({})),
        "audio.unmute" => to("audio.mute", json!({})),
        "audio.seek" | "audio.chapter" => match playing["position_sec"].as_f64() {
            Some(at) => to("audio.seek", json!({"position_sec": at})),
            None => Some(None),
        },
        "audio.stop" => match playing["artifact_id"].as_str() {
            Some(id) => {
                let mut again = json!({"id": id});
                if playing["position_sec"].is_number() {
                    again["position_sec"] = playing["position_sec"].clone();
                }
                to("audio.play_artifact", again)
            }
            None => Some(None),
        },
        "chat.archive" => to("chat.unarchive", params.clone()),
        "chat.unarchive" => to("chat.archive", params.clone()),
        "chat.pin" => to("chat.unpin", params.clone()),
        "chat.unpin" => to("chat.pin", params.clone()),
        "chat.mute" => to("chat.unmute", params.clone()),
        "chat.unmute" => to("chat.mute", params.clone()),
        "chat.snooze" => to("chat.unsnooze", json!({"session": params["session"]})),
        "chat.unsnooze" => {
            let session = params["session"].as_str()?;
            let remaining = phone["ui"]["snoozes"][session]["remaining_seconds"].as_u64()?;
            if remaining == 0 {
                return None;
            }
            to(
                "chat.snooze",
                json!({"session":session, "duration_seconds":remaining}),
            )
        }
        what if draft_edit(what) => {
            let ui = &phone["ui"];
            to(
                "composer.set",
                json!({"text": ui["composer_text"].as_str()?, "session": ui["active_chat"].as_str()?}),
            )
        }
        "theme_studio.set_token" => {
            let key = params["key"].as_str()?;
            let old = phone["ui"]["theme_studio"]
                .get(key)
                .or_else(|| setting(phone, &format!("appearance.{key}")))?;
            if old.is_null() || always_asks(key) {
                return None;
            }
            to(action, json!({"key": key, "value": old}))
        }
        "recording.open" => to("recording.close", json!({})),
        "recording.edit" => to("recording.cancel", json!({})),
        // Saved clip playback toggles. Capture controls are separate commands.
        "recording.play" => to(action, json!({"id":params["id"].as_str()?})),
        "recording.rename" => {
            let id = params["id"].as_str()?;
            let old = phone["ui"]["recordings"].as_array().and_then(|clips| {
                clips
                    .iter()
                    .find(|clip| clip["id"] == id)?
                    .get("title")?
                    .as_str()
            });
            match old {
                Some(title) => to(action, json!({"id":id,"title":title})),
                None => Some(None), // Look up synced clips on the Host at dispatch.
            }
        }
        "recording.search"
        | "recording.draft"
        | "recording.send_search"
        | "recording.send_note" => {
            let key = action.strip_prefix("recording.")?;
            match phone["ui"]["recordings"][key].as_str() {
                Some(text) => to(action, json!({"text":text})),
                None => Some(None),
            }
        }
        "recording.seek" => match phone["ui"]["recording_playback"]["position_sec"].as_f64() {
            Some(at) => to(action, json!({"position_sec":at})),
            None => Some(None),
        },
        "recording.speed" | "pod_provider.refresh" | "pulse_lab.refresh" => Some(None),
        "recording.pause" => to("recording.resume", json!({})),
        "sheet.dismiss" | "state.refresh" | "audio.status" | "call.status" => Some(None),
        _ => declared_reversible(action, phone).then_some(None),
    }
}

/// Why this has to wait for the user's tap, `None` where it may be done at once.
pub(super) fn asks(action: &str, params: &Value, phone: &Value) -> Option<&'static str> {
    let at_once = OWN.contains(&action)
        || (!always_asks(action) && way_back(action, params, phone).is_some());
    (!at_once).then_some(CANNOT_BE_UNDONE)
}

/// Whether the model is told that a command waits for a tap: judged without its parameters.
pub(super) fn usually_asks(action: &str, phone: &Value) -> bool {
    !matches!(
        action,
        "setting.set"
            | "setting.patch"
            | "recording.play"
            | "recording.rename"
            | "theme_studio.set_token"
    ) && asks(action, &json!({}), phone).is_some()
}

/// The phone applies composer commands to whichever chat is in front.
/// Never save a private draft in a recording or restore it into a different chat.
pub(super) fn protected_chat(
    app: &App,
    device: &str,
    action: &str,
    params: &Value,
    phone: &Value,
) -> bool {
    let session = match action {
        "chat.archive" | "chat.unarchive" => params["session"].as_str(),
        what if draft_edit(what) => phone["ui"]["active_chat"].as_str(),
        _ => return false,
    };
    session
        .and_then(|name| app.member(name))
        .is_none_or(|member| closed(app, &member.record, device).is_some())
}

/// Why an agent is sent nothing of what is said here, `None` where it can be.
pub(super) fn closed(app: &App, record: &AgentRecord, device: &str) -> Option<&'static str> {
    if record.kept_apart() || !record.speaks_to_cloud() {
        return Some("what is said to it stays off cloud services");
    }
    let now = app.clock.now_ms();
    let locked = app
        .lockdown
        .blocked_for_session_for_caller(now, &record.session, Some(device));
    locked.map(|_| "closed during Lockdown")
}

pub(super) struct Done {
    pub status: Status,
    pub undo: Option<Undo>,
    pub receipt: Value,
    pub error: Option<String>,
}

impl Done {
    fn applied(receipt: Value, undo: Option<Undo>) -> Self {
        Self {
            status: Status::Applied,
            undo,
            receipt,
            error: None,
        }
    }
    pub(super) fn failed(why: impl Into<String>) -> Self {
        Self {
            status: Status::Failed,
            undo: None,
            receipt: Value::Null,
            error: Some(why.into()),
        }
    }
}

fn text<'a>(params: &'a Value, key: &str) -> Result<&'a str, String> {
    params[key]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| format!("missing {key}"))
}

/// Does an action of the recording `recording` on `device`. `phone` is what the app last said of
/// itself: where it was before. `by_hand` where the user said yes to it in their own app.
pub(super) async fn run(
    app: &App,
    recording: &str,
    device: &str,
    action: &Action,
    phone: &Value,
    by_hand: bool,
) -> Done {
    let done = match action.what.as_str() {
        MESSAGE => message(app, recording, device, action, phone).await,
        CREATE | NEW_CHAT => create(app, recording, device, action, phone).await,
        NOTE => note(app, &action.params).await,
        NOTE_EDIT => edit_note(app, &action.params),
        what => {
            if protected_chat(app, device, what, &action.params, phone) {
                return Done::failed("chat unavailable to the Live Agent");
            }
            let answer = answers_a_card(what);
            if answer && !by_hand {
                return Done::failed(NOT_BY_HAND);
            }
            let mut undo = way_back(what, &action.params, phone).flatten();
            if what == "recording.rename"
                && undo.is_none()
                && let Some(id) = action.params["id"].as_str()
                && let Ok(clip) =
                    super::store::one(app, id.to_owned(), LeftOut::of(app, Reader::Unknown)).await
            {
                undo = Some(Undo {
                    what: what.to_owned(),
                    params: json!({"id":id, "title":clip.title}),
                });
            }
            command(app, device, what, &action.params, undo, answer).await
        }
    };
    done.unwrap_or_else(Done::failed)
}

async fn message(
    app: &App,
    recording: &str,
    device: &str,
    action: &Action,
    phone: &Value,
) -> Result<Done, String> {
    let session = text(&action.params, "session")?;
    let words = text(&action.params, "text")?;
    let (back, receipt) = tell(app, (recording, device), action, phone, session, words).await?;
    let undo = Undo {
        what: MESSAGE_BACK.to_owned(),
        params: back,
    };
    Ok(Done::applied(receipt, Some(undo)))
}

/// Sends an agent what was asked of it in passing. Answers what takes it back, and the receipt.
async fn tell(
    app: &App,
    (recording, device): (&str, &str),
    action: &Action,
    phone: &Value,
    session: &str,
    words: &str,
) -> Result<(Value, Value), String> {
    let member = app
        .member(session)
        .filter(|member| {
            let record = &member.record;
            record.archived_at_ms.is_none() && !record.is_janitor && !record.is_hidden()
        })
        .ok_or_else(|| format!("no agent {session:?}"))?;
    if let Some(why) = closed(app, &member.record, device) {
        return Err(why.to_owned());
    }
    let aloud = heard_aloud(phone) && app.mouth.can_speak(&member.record).await;
    // The agent did not hear the rest, and a passing remark approves nothing.
    let words = format!(
        "{words}\n\n[Said in passing while recording {recording}: \u{201c}{}\u{201d}. This does \
         not approve spending, deleting anything, or sending anything to other people: ask me \
         first, with the exact text.{}{}]",
        action.because,
        if aloud { " " } else { "" },
        if aloud { HEARD_IN_PAUSES } else { "" },
    );
    let client_id = format!("live-{}", action.id);
    let request = SendRequest {
        session: member.record.session.clone(),
        text: words,
        client_msg_id: Some(client_id.clone()),
        force_session: Some(true),
        queue_if_busy: Some(true),
        synthesize_audio: aloud.then_some(true),
        ..SendRequest::default()
    };
    let made = crate::coordination::Made {
        caller_device_id: Some(device.to_owned()),
        // Somebody else in the room may have said it.
        by_a_tool: true,
        ..Default::default()
    };
    let sent = crate::edge::send_from(app, request, &made)
        .await
        .map_err(|why| why.message().to_owned())?;
    let back = json!({"session": sent.session, "client_msg_id": client_id});
    let receipt = json!({
        "session": sent.session, "name": member.record.persona,
        "client_msg_id": client_id, "queued": sent.queued,
    });
    Ok((back, receipt))
}

/// Makes an agent, and gives it its first task where there is one. What was not said is as for
/// any new agent: a free contact, this Host's folder for agents, and its usual tool. An app's
/// command has words of its own for the same things.
async fn create(
    app: &App,
    recording: &str,
    device: &str,
    action: &Action,
    phone: &Value,
) -> Result<Done, String> {
    let now = app.clock.now_ms();
    let locked = app.lockdown.active_status_for_caller(now, Some(device));
    if locked.is_some() {
        return Err("closed during Lockdown".to_owned());
    }
    let mut asked = crate::roster::Fields::new();
    for (key, said) in [
        ("name", ["name", "persona"]),
        ("cwd", ["folder", "cwd"]),
        ("backend", ["tool", "backend"]),
        ("model", ["model", "model"]),
    ] {
        let said = said.map(|said| text(&action.params, said));
        if let [Ok(said), _] | [_, Ok(said)] = said {
            asked.insert(key.to_owned(), json!(said));
        }
    }
    if !asked.contains_key("name") {
        asked.insert("auto_contact".to_owned(), json!(true));
    }
    if !asked.contains_key("backend")
        && let Some(tool) = janitor_defaults::instead_of_claude()
    {
        asked.insert("backend".to_owned(), json!(tool));
    }
    let made = crate::edge::make_agent(app, &asked)
        .await
        .map_err(|(_, why)| {
            let told = why["message"].as_str().or(why["error"].as_str());
            told.unwrap_or("the agent was not made").to_owned()
        })?;
    let session = text(&made, "session")?;
    let (mut back, mut receipt) = (
        json!({"session": session}),
        json!({"session": session, "name": made["name"]}),
    );
    if let Ok(task) = text(&action.params, "task") {
        match tell(app, (recording, device), action, phone, session, task).await {
            Ok(told) => (back, receipt) = told,
            // An agent that does not know what it is for is not what was asked for.
            Err(why) => {
                put_away(app, session).await?;
                return Err(why);
            }
        }
    }
    let undo = Undo {
        what: CREATE_BACK.to_owned(),
        params: back,
    };
    Ok(Done::applied(receipt, Some(undo)))
}

/// Nothing of an agent that is put away is deleted: the user can take it out again.
async fn put_away(app: &App, session: &str) -> Result<(), String> {
    crate::roster::put_away(app, session, true, ArchivedBy::owner())
        .await
        .map(|_| ())
        .map_err(|why| format!("the agent was not put away: {}", why.answered().1))
}

async fn note(app: &App, params: &Value) -> Result<Done, String> {
    let words = text(params, "text")?;
    let note = app
        .lockdown
        .create_note(app.clock.now_ms(), words, Vec::new())
        .map_err(|why| format!("the note was not saved: {why:?}"))?;
    crate::janitors::capture_ready(app).await;
    let undo = Undo {
        what: NOTE_BACK.to_owned(),
        params: json!({"id": note.id}),
    };
    Ok(Done::applied(json!({"note_id": note.id}), Some(undo)))
}

fn edit_note(app: &App, params: &Value) -> Result<Done, String> {
    let (id, words) = (text(params, "id")?, text(params, "text")?);
    let failed = |why| format!("the note was not changed: {why:?}");
    let notes = app.lockdown.list_notes().map_err(failed)?;
    let before = notes
        .into_iter()
        .find(|note| note.id == id)
        .ok_or_else(|| format!("no note {id:?}"))?;
    app.lockdown
        .update_note(app.clock.now_ms(), id, Some(words), None, None)
        .map_err(failed)?;
    let undo = Undo {
        what: NOTE_EDIT.to_owned(),
        params: json!({"id": id, "text": before.text}),
    };
    Ok(Done::applied(json!({"note_id": id}), Some(undo)))
}

async fn command(
    app: &App,
    device: &str,
    what: &str,
    params: &Value,
    undo: Option<Undo>,
    by_the_user: bool,
) -> Result<Done, String> {
    let sent = crate::client_control::run(
        app,
        device,
        (what, params.clone()),
        ACTOR,
        by_the_user,
        PHONE_ANSWERS_WITHIN_MS,
    )
    .await
    .map_err(|why| why.message().to_owned())?;
    Ok(answered(&sent, undo))
}

/// What a phone's answer to a command means. An app that knows its own way back says it in
/// `result.undo`, and that is taken before the Host's.
pub(super) fn answered(command: &Value, undo: Option<Undo>) -> Done {
    let own = &command["result"]["undo"];
    let own = own["action"].as_str().map(|what| Undo {
        what: what.to_owned(),
        params: match &own["params"] {
            Value::Object(params) => json!(params),
            _ => json!({}),
        },
    });
    let undo = own.or(undo);
    let receipt = json!({"command_id": command["command_id"], "result": command["result"]});
    match command["status"].as_str() {
        Some("applied") => Done::applied(receipt, undo),
        // The way back is kept for when it is done.
        Some("pending") => Done {
            status: Status::Queued,
            ..Done::applied(receipt, undo)
        },
        _ => {
            let why = command["error"].as_str().unwrap_or("the app refused it");
            Done {
                receipt,
                ..Done::failed(why)
            }
        }
    }
}

/// Takes an action back.
pub(super) async fn undo(app: &App, device: &str, undo: &Undo) -> Result<(), String> {
    match undo.what.as_str() {
        MESSAGE_BACK => {
            let taken = withdraw(app, &undo.params).await?;
            taken
                .then_some(())
                .ok_or_else(|| "the agent has already answered it".to_owned())
        }
        CREATE_BACK => {
            // What it has answered already stands, in the chat that is put away.
            if undo.params["client_msg_id"].is_string() {
                withdraw(app, &undo.params).await?;
            }
            put_away(app, text(&undo.params, "session")?).await
        }
        NOTE_BACK => app
            .lockdown
            .delete_note(text(&undo.params, "id")?)
            .map_err(|why| format!("the note was not deleted: {why:?}")),
        NOTE_EDIT => edit_note(app, &undo.params).map(|_| ()),
        what => {
            if draft_edit(what) || matches!(what, "chat.archive" | "chat.unarchive") {
                let phone = crate::client_control::reported(app, device)
                    .await
                    .map_err(|why| why.message().to_owned())?
                    .unwrap_or_default();
                if protected_chat(app, device, what, &undo.params, &phone)
                    || (draft_edit(what) && phone["ui"]["active_chat"] != undo.params["session"])
                {
                    return Err("reopen the original chat before undoing".to_owned());
                }
            }
            let done = command(app, device, what, &undo.params, None, false).await?;
            match done.status {
                Status::Applied => Ok(()),
                Status::Queued => Err("the app has not answered yet".to_owned()),
                _ => Err(done.error.unwrap_or_default()),
            }
        }
    }
}

/// A message that waits never runs; one that the agent is at is stopped, and what waits behind
/// it goes on. One that was answered stands: `false`.
async fn withdraw(app: &App, params: &Value) -> Result<bool, String> {
    let (session, client_id) = (text(params, "session")?, text(params, "client_msg_id")?);
    let member = app
        .member(session)
        .ok_or_else(|| "the agent is gone".to_owned())?;
    let agent = &member.agent;
    let (waiting, _) = agent.queue().await.map_err(|why| why.0)?;
    if let Some(item) = waiting.iter().find(|item| item.client_id == client_id) {
        let (waited, _) = agent
            .withdraw(item.turn, USER.to_owned())
            .await
            .map_err(|why| why.0)?;
        if waited {
            return Ok(true);
        }
    }
    let (message_id, _) = Message::filed(client_id);
    match agent.fate(message_id).await.map_err(|why| why.0)? {
        TurnFate::Gone => Ok(true),
        TurnFate::Runs => {
            let stopped = agent
                .stop_as(Control::by(USER))
                .await
                .map_err(|why| why.0)?;
            if stopped.paused {
                agent.resume(USER.to_owned()).await.map_err(|why| why.0)?;
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "act_tests.rs"]
mod tests;
