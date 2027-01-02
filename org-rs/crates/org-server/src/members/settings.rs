//! The settings of the caller, which are their own to choose.
use axum::extract::State;
use axum::routing::patch;
use axum::{Json, Router};
use org_core::auth::Session;
use org_core::events::record_me_updated;
use org_core::settings::{
    self, Setting, ACTS, AGENTS_READ_CHATS, BEFORE_SHARING, DECIDE, NEW_DEVICES,
};
use org_core::{acts, devices, record_audit, ApiError, AppState};
use org_rooms::telling_of_agents;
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
    /// Whether it is about who gets at what is the member's.
    fn is_about_access(&self) -> bool {
        let of_agents = self.agents_read_chats.is_some() || !self.agents_may.is_empty();
        of_agents || self.new_devices.is_some()
    }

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

async fn change(
    State(state): State<AppState>,
    session: Session,
    Json(patch): Json<SettingsPatch>,
) -> Result<Json<Value>, ApiError> {
    let settings = state.db.write(|conn| {
        let person = session.themselves(conn)?;
        if patch.is_about_access() {
            acts::only_if_asked(conn, &person, &DECIDE)?;
        }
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
