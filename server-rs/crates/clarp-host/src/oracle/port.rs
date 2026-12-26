//! SOLID port trait and concrete `App` adapter for Oracle control-plane routes.

use axum::http::StatusCode;
use clarp_kernel::oracle::{
    self, CONTACT_AGENT_KEY, CONTACT_KEY, ELEVEN_MODEL_KEY, GEMINI_MODEL_KEY, PRIMARY_BACKEND_KEY,
    PRIMARY_EFFORT_KEY, PRIMARY_MODEL_KEY, VOICE_KEY,
};
use clarp_kernel::python;
use futures_util::future::BoxFuture;
use serde_json::{Map, Value};

use super::{
    agents, effective_primary, eleven_realtime_enabled, ensure_internal_primary, keep_contact,
    managed, primary_config, primary_payload, tools, voice_plan, voice_told,
};
use crate::edge::{ApiError, App};
use crate::fleet::{Directory, Member};
use crate::owner::OwnerFile;

/// A session alone cannot identify the contact of an older choice or thread
/// once a different agent has held that session.
pub(super) fn session_reused(directory: &Directory, session: &str) -> bool {
    directory.gone.values().any(|(_, old)| old == session)
}

fn saved_id(directory: &Directory) -> Option<&str> {
    directory
        .setting(CONTACT_AGENT_KEY)
        .filter(|id| !id.is_empty())
}

/// Resolve the choice from one roster snapshot. A stale choice is distinct
/// from the absence of a choice, which selects the internal primary.
pub(super) fn saved_contact(directory: &Directory) -> Result<Option<&Member>, &str> {
    let kept = python::strip(directory.setting(CONTACT_KEY).unwrap_or_default());
    if kept.is_empty() {
        return Ok(None);
    }
    let member = if let Some(id) = saved_id(directory) {
        tools::live_contact(directory, kept).filter(|member| member.record.agent_id == id)
    } else {
        // Legacy settings can be aliases. Never promote a deleted session
        // to a new agent's session or persona, even on the first read.
        let (legacy, _) = oracle::contact(kept, &agents(directory));
        if legacy.session.is_empty()
            || session_reused(directory, kept)
            || (legacy.session != kept && session_reused(directory, &legacy.session))
        {
            return Err(kept);
        }
        tools::live_contact(directory, &legacy.session)
    };
    Ok(Some(member.ok_or(kept)?.as_ref()))
}

/// Narrow port backing `/oracle/status`, `/oracle/contact`, `/oracle/primary`,
/// and `/oracle/voice-provider`.
pub trait OracleControlPort: Clone + Send + Sync + 'static {
    fn status_payload(&self, owner: Option<String>) -> BoxFuture<'_, Value>;
    fn contact_read(&self) -> BoxFuture<'_, Result<Value, ApiError>>;
    fn contact_choose(&self, named: Value) -> BoxFuture<'_, Result<Value, ApiError>>;
    fn primary_read(&self) -> BoxFuture<'_, Value>;
    fn primary_update(&self, said: Map<String, Value>) -> BoxFuture<'_, Result<Value, ApiError>>;
    fn voice_read(&self) -> BoxFuture<'_, Value>;
    fn voice_choose(
        &self,
        chosen: &'static str,
        model: Option<String>,
        voice: Option<String>,
        openai: Map<String, Value>,
    ) -> BoxFuture<'_, Result<Value, ApiError>>;
}

impl OracleControlPort for App {
    fn status_payload(&self, owner: Option<String>) -> BoxFuture<'_, Value> {
        Box::pin(async move {
            let (voice_choice, access) = voice_plan(self, &self.fleet.directory());
            let selected = access.selected(&voice_choice);
            let has_openai_key = matches!(selected, Ok(None)) && self.ears.key("openai").is_some();
            let mut status =
                clarp_oracle::build_status_payload(&clarp_oracle::StatusContractInput {
                    has_openai_key,
                    live_model: self.config.live_model,
                    default_voice: oracle::voice::voice(),
                    voice_choice: &voice_choice,
                });
            if voice_choice["provider"] == "gemini"
                && voice_choice["gemini"]["model"] == oracle::GEMINI_DUPLEX_MODEL
            {
                status["v2"]["text_input"] = Value::Bool(false);
            }
            if voice_choice["selected"] == "muse" && voice_choice["provider"] != "muse" {
                status["v2"]["available"] = Value::Bool(false);
                status["v2"]["direct_contact_available"] = Value::Bool(false);
            }
            if voice_choice["provider"] == "muse" {
                let v2 = &mut status["v2"];
                v2["model"] = voice_choice["muse"]["model"].clone();
                v2["voice"] = voice_choice["muse"]["voice"].clone();
                v2["text_input"] = Value::Bool(false);
            }
            if let Ok(Some(_)) = selected {
                let v2 = &mut status["v2"];
                v2["available"] = Value::Bool(true);
                v2["direct_contact_available"] = Value::Bool(true);
                v2["tools"] = Value::Bool(true);
                v2["direct_contact_tools"] = Value::Bool(true);
                v2["direct_contact_context"] = Value::Bool(true);
                v2["text_input"] = Value::Bool(true);
                v2["source"] = voice_choice["gemini"]["source"].clone();
            }
            let webrtc = has_openai_key && super::call::webrtc::selected(&voice_choice);
            let settings = super::live_settings(self);
            let stored = if webrtc && settings["store_sessions"] == true {
                if let Some(owner) = owner {
                    super::memory::with_memory(self, |memory| {
                        memory
                            .stored_live_session(&owner, None)
                            .map(|(_, stored)| stored.id.clone())
                    })
                    .await
                    .ok()
                    .flatten()
                } else {
                    None
                }
            } else {
                None
            };
            if webrtc {
                status["v2"]["voice"] = voice_choice["openai"]["voice"].clone();
            }
            super::call::webrtc::capability_fields(
                &mut status["v2"],
                webrtc,
                &settings,
                stored.as_deref(),
            );
            if webrtc {
                status["v2_tinkered"] = status["v2"].clone();
                status["v2_tinkered"]["router"] = Value::String("api".into());
                // Its own agent can think behind this voice, whose provider bills by the minute.
                status["v2"]["agent_mind"] = Value::Bool(true);
                status["v2"]["voice_usd_per_minute"] =
                    Value::from(clarp_kernel::oracle::mind::VOICE_USD_PER_MINUTE);
            } else {
                super::call::webrtc::pack_fields(
                    &mut status["v2_tinkered"],
                    false,
                    &settings,
                    None,
                );
            }
            status
        })
    }

    fn contact_read(&self) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let _turn = self.oracle.turn.lock().await;
            let directory = self.fleet.directory();
            let told = match saved_contact(&directory) {
                Ok(None) => oracle::Contact::default(),
                Ok(Some(member)) => {
                    if saved_id(&directory).is_none() {
                        keep_contact(self, Some(member)).await?;
                    }
                    oracle::Contact {
                        session: member.record.session.clone(),
                        persona: member.record.persona.clone(),
                        ..Default::default()
                    }
                }
                Err(gone) => {
                    keep_contact(self, None).await?;
                    eprintln!(
                        "clarp-host: the Oracle's contact is no agent any more oracleContactStale cleared={gone:?}"
                    );
                    oracle::Contact {
                        stale: gone.to_string(),
                        ..Default::default()
                    }
                }
            };
            Ok(told.told())
        })
    }

    fn contact_choose(&self, named: Value) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let _turn = self.oracle.turn.lock().await;
            let directory = self.fleet.directory();
            let chosen = oracle::choose_contact(&named, &agents(&directory));
            let (told, kept) = chosen.map_err(|why| ApiError::new(StatusCode::CONFLICT, why))?;
            let member = if let Some(session) = kept {
                let live = tools::live_contact(&directory, &session);
                let missing = || ApiError::new(StatusCode::CONFLICT, oracle::NO_SUCH_CONTACT);
                Some(live.ok_or_else(missing)?.as_ref())
            } else {
                None
            };
            keep_contact(self, member).await?;
            let session = Some(told.session.as_str()).filter(|session| !session.is_empty());
            let session = session.unwrap_or("-");
            eprintln!(
                "clarp-host: the Oracle's contact is chosen oracleContactSet session={session}"
            );
            Ok(told.told())
        })
    }

    fn primary_read(&self) -> BoxFuture<'_, Value> {
        Box::pin(async move { primary_payload(self) })
    }

    fn primary_update(&self, said: Map<String, Value>) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let _turn = self.oracle.turn.lock().await;
            let current = if said.contains_key("backend") {
                // An explicit backend must not inherit an implicit managed model.
                primary_config(&self.fleet.directory())
            } else {
                effective_primary(self, &self.fleet.directory())
            };
            let updated = clarp_oracle::validate_primary_update(
                &current,
                &said,
                clarp_backend::canonical_id,
                |b| clarp_backend::by_id(b).is_some(),
                |backend, effort| {
                    clarp_kernel::roster::effort(effort, clarp_backend::efforts(backend))
                },
            )
            .map_err(|err| ApiError::new(StatusCode::BAD_REQUEST, err.message))?;

            self.fleet
                .set(vec![
                    (PRIMARY_BACKEND_KEY.to_string(), updated.backend),
                    (PRIMARY_MODEL_KEY.to_string(), updated.model),
                    (PRIMARY_EFFORT_KEY.to_string(), updated.effort),
                ])
                .await?;

            let has_internal = self.fleet.directory().oracle_internal().is_some();
            if has_internal && let Err(why) = ensure_internal_primary(self).await {
                return Err(ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, why));
            }

            Ok(primary_payload(self))
        })
    }

    fn voice_read(&self) -> BoxFuture<'_, Value> {
        Box::pin(async move { voice_told(self, &self.fleet.directory()) })
    }

    fn voice_choose(
        &self,
        chosen: &'static str,
        model: Option<String>,
        voice: Option<String>,
        openai: Map<String, Value>,
    ) -> BoxFuture<'_, Result<Value, ApiError>> {
        Box::pin(async move {
            let selects_model = model.is_some();
            let mut settings = vec![(VOICE_KEY.to_string(), chosen.to_string())];
            if let Some(model) = model {
                let key = if chosen == "gemini" {
                    GEMINI_MODEL_KEY
                } else {
                    ELEVEN_MODEL_KEY
                };
                settings.push((key.to_string(), model));
            }
            let _turn = self.oracle.turn.lock().await;
            if chosen == "muse" {
                if voice_told(self, &self.fleet.directory())["muse"].is_null() {
                    return Err(ApiError::new(
                        StatusCode::CONFLICT,
                        "Muse Realtime Voice unavailable on this computer",
                    ));
                }
                if let Some(voice) = voice {
                    settings.push((oracle::MUSE_VOICE_KEY.into(), voice));
                }
            }
            if chosen == "elevenlabs"
                && !OwnerFile::new(self.config.speech_keys.clone())
                    .read()
                    .as_ref()
                    .is_some_and(eleven_realtime_enabled)
            {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "Eleven Realtime is disabled on this computer",
                ));
            }
            if chosen == "gemini" {
                let access = managed::Access::resolve(self, &self.fleet.directory());
                let billing = match access {
                    managed::Access::Live(_) if !selects_model => "managed",
                    managed::Access::Live(_) => {
                        return Err(ApiError::new(
                            StatusCode::CONFLICT,
                            "The managed Gemini model is set by its gateway",
                        ));
                    }
                    managed::Access::Personal => "personal",
                    _ => {
                        return Err(ApiError::new(
                            StatusCode::CONFLICT,
                            "Gemini Live unavailable",
                        ));
                    }
                };
                settings.push((managed::BILLING.into(), billing.into()));
            }
            if !openai.is_empty() {
                let owners = super::oracle_voice_file(self);
                owners
                    .writable_oracle_file()
                    .and_then(|()| {
                        owners.edit_speech_section("oracle", |oracle| {
                            if !oracle.contains_key("openai_live") {
                                oracle.insert(
                                    "openai_live",
                                    toml_edit::Item::Table(toml_edit::Table::new()),
                                );
                            }
                            let live = oracle
                                .get_mut("openai_live")
                                .and_then(toml_edit::Item::as_table_like_mut)
                                .ok_or(std::io::ErrorKind::InvalidData)?;
                            for (field, value) in openai {
                                let value = match value {
                                    Value::String(s) => toml_edit::value(s),
                                    Value::Bool(b) => toml_edit::value(b),
                                    Value::Number(n) => {
                                        if let Some(i) = n.as_i64() {
                                            toml_edit::value(i)
                                        } else {
                                            toml_edit::value(
                                                n.as_f64()
                                                    .ok_or(std::io::ErrorKind::InvalidData)?,
                                            )
                                        }
                                    }
                                    _ => {
                                        live.remove(&field);
                                        continue;
                                    }
                                };
                                live.insert(&field, value);
                            }
                            Ok(())
                        })
                    })
                    .map_err(|_| {
                        ApiError::new(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "The computer could not update its speech configuration",
                        )
                    })?;
            }
            self.fleet.set(settings).await?;
            let told = voice_told(self, &self.fleet.directory());
            let (selected, effective) = (&told["selected"], &told["provider"]);
            eprintln!(
                "clarp-host: the Oracle's voice is chosen oracleVoiceProvider selected={selected} \
                 effective={effective}"
            );
            Ok(told)
        })
    }
}
