//! The settings of the caller, which are their own to choose.
use axum::extract::State;
use axum::routing::patch;
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::events::record_me_updated;
use org_core::settings::{
    self, Setting, ACTS, AGENTS_READ_CHATS, BEFORE_SHARING, DECIDE, NEW_DEVICES,
};
use org_core::{act_cards, acts, devices, record_audit, ApiError, AppState, Principal};
use org_rooms::telling_of_agents;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) fn router() -> Router<AppState> {
    Router::new().route("/v1/me/settings", patch(change))
}

/// What is left out stays as it is.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsPatch {
    new_devices: Option<String>,
    agents_read_chats: Option<String>,
    before_sharing: Option<String>,
    #[serde(default)]
    agents_may: BTreeMap<String, String>,
}

impl SettingsPatch {
    fn named(&self) -> Result<Vec<(&'static Setting, &str)>, ApiError> {
        let all = [
            (&NEW_DEVICES, &self.new_devices),
            (&AGENTS_READ_CHATS, &self.agents_read_chats),
            (&BEFORE_SHARING, &self.before_sharing),
        ];
        let named = all.into_iter();
        let named = named.filter_map(|(setting, word)| Some((setting, word.as_deref()?)));
        let mut named: Vec<_> = named.collect();
        for (name, word) in &self.agents_may {
            let act = ACTS.into_iter().find(|act| act.name() == name);
            let act = act.ok_or_else(|| {
                let acts = ACTS.map(Setting::name).join("', '");
                ApiError::bad_request("invalid_settings", format!("agents_may has '{acts}'"))
            })?;
            named.push((act, word));
        }
        for (setting, word) in &named {
            setting.check(word)?;
        }
        if named.is_empty() {
            return Err(ApiError::bad_request(
                "empty_patch",
                "name at least one setting",
            ));
        }
        Ok(named)
    }
}

/// What somebody may do for the member, or read of theirs, with this word and not before, as the
/// member is asked about it. `None`: nothing.
fn opened(
    conn: &Connection,
    user_id: &str,
    setting: &Setting,
    word: &str,
) -> Result<Option<String>, ApiError> {
    let before = setting.word(conn, user_id)?;
    if before == word {
        return Ok(None);
    }
    let what = match (setting.name(), word) {
        ("new_devices", "open") => {
            "every new device that signs in as you reads your messages at once".to_string()
        }
        ("agents_read_chats", "all") => "your agents read all of your direct messages".to_string(),
        ("new_devices" | "agents_read_chats" | "before_sharing", _) => return Ok(None),
        (act, _) => {
            let words = ["never", "asked", "always"];
            let how_far = |word: &str| words.iter().position(|one| *one == word);
            if how_far(word) < how_far(&before) {
                return Ok(None);
            }
            let does = match act {
                "seat" => "let each other into your direct messages",
                "call" => "ring people for you",
                "share" => "share what is in your direct messages",
                "write" => "write messages in your name",
                _ => "change what you can change in your app",
            };
            let when = match word {
                "always" => "by themselves",
                _ => "when you ask for it",
            };
            format!("your agents {does} {when}")
        }
    };
    Ok(Some(what))
}

/// What opens something takes the member's own word, and from a Host their yes in an app. Any other
/// change of who gets at what is theirs takes their own word.
fn require_their_word(
    conn: &Connection,
    person: &Principal,
    patch: &SettingsPatch,
) -> Result<(), ApiError> {
    let named = patch.named()?;
    let mut opens = Vec::new();
    for (setting, word) in &named {
        opens.extend(opened(conn, &person.user_id, setting, word)?);
    }
    let of_access = |(setting, _): &&(&Setting, &str)| setting.name() != BEFORE_SHARING.name();
    if named.iter().filter(of_access).count() > opens.len() {
        acts::only_if_asked(conn, person, &DECIDE)?;
    }
    if opens.is_empty() {
        return Ok(());
    }
    let question = format!("From now on: {}. Do you want that?", opens.join("; "));
    let named = named
        .into_iter()
        .map(|(setting, word)| (setting.name(), word));
    act_cards::only_with_a_yes(conn, person, question, named.collect())
}

async fn change(
    State(state): State<AppState>,
    session: Session,
    Json(patch): Json<SettingsPatch>,
) -> Result<Json<Value>, ApiError> {
    let settings = state.db.write(|conn| {
        let person = session.themselves(conn)?;
        require_their_word(conn, &person, &patch)?;
        let changed = telling_of_agents(conn, &state.org_id, &person.user_id, || {
            let mut changed = Vec::new();
            for (setting, word) in patch.named()? {
                if setting.decide(conn, &person, word)? {
                    changed.push(setting.name());
                }
            }
            Ok(changed)
        })?;
        // Those that wait at this moment are new devices too.
        if let Some(from) = settings::new_device_reads_from(conn, &person.user_id)? {
            devices::let_in_waiting(conn, &person.user_id, from)?;
        }
        if !changed.is_empty() {
            record_me_updated(conn, &state.org_id, &person.user_id, "settings")?;
            // Administrators read the log of actions. What a member opened is not for them to know.
            record_audit(
                conn,
                Some(&person.user_id),
                "member.settings_update",
                &person.user_id,
                "success",
                &person.noting(json!({"fields": changed})),
            )?;
        }
        settings::described(conn, &person.user_id)
    })?;
    state.org_events.send_replace(());
    Ok(Json(json!({"settings": settings})))
}
