//! Agent creation, relaunch, adoption, removal, focus selection, and janitor/Oracle provisioning.

mod create;
mod relaunch;
mod storage;

use std::path::Path;
use std::sync::Arc;

use clarp_kernel::launch_directories as launches;
use clarp_kernel::personas::{self, Owner};
use clarp_kernel::voice_names::Snapshot as VoiceCatalogue;
use clarp_kernel::{helpers, python, roster};
use clarp_protocol::requests::CreateAgentRequest;
use clarp_speech::listen::strip;
use tokio::sync::oneshot;

use crate::agent::{self, Unavailable};
use crate::{ids, wire};

use super::boot::{retire_goals, setup};
use super::records::{bound_as, creation_picture, voice_or_contact};
use super::{
    AgentRecord, ContactAsked, Fleet, Forked, Member, NotMade, RECEIVED_SESSION, Told, non_empty,
    picture_name,
};

impl Fleet {
    /// The models and profiles of whatever governs an agent of this organization, or of none.
    fn routing(&self, org_id: Option<&str>) -> crate::config::EffectiveGateway {
        let own = crate::org::HostsOwn::of(&self.works.config);
        self.works.org.governing(org_id, own).routing()
    }

    pub(super) fn tell_roster(&self, kind: &str, session: &str) {
        self.works
            .hub
            .publish(wire::roster(kind, session), self.now_ms());
    }

    pub(super) fn taken(&self, session: &str) -> bool {
        let reserved = [
            clarp_kernel::oracle::INTERNAL_PRIMARY_SESSION,
            RECEIVED_SESSION,
        ]
        .contains(&session);
        let held = self.held.iter().any(|name| name.session == session);
        reserved
            || held
            || self
                .members
                .iter()
                .any(|member| member.record.session == session)
    }

    pub(super) fn check_creation_voice(
        &self,
        file: &toml::Table,
        persona: &str,
        voice_id: &str,
        definition: Option<&serde_json::Value>,
        before: Option<&AgentRecord>,
    ) -> Result<(), NotMade> {
        let Some(selected) = personas::cartesia_of(voice_id) else {
            return Ok(());
        };
        let settings = crate::owner::voices(file);
        let voice_of = |name: &str, voice: &str| {
            personas::cartesia_of(voice)
                .or_else(|| settings.cartesia_voice_for(name).map(str::to_owned))
        };
        let persona_voice = definition
            .and_then(|row| row["voice_id"].as_str())
            .unwrap_or("");
        if voice_of(persona, persona_voice).as_deref() == Some(selected.as_str())
            || before.is_some_and(|record| {
                voice_of(&record.persona, &record.voice_id).as_deref() == Some(selected.as_str())
            })
        {
            return Ok(());
        }
        if let Some(other) = self.members.iter().find(|member| {
            let record = &member.record;
            !record.is_janitor
                && before.is_none_or(|before| before.agent_id != record.agent_id)
                && voice_of(&record.persona, &record.voice_id).as_deref() == Some(selected.as_str())
        }) {
            let why = format!("That voice is already used by {}.", other.record.persona);
            return Err(Told::new(409, "voice_in_use", why).into());
        }
        Ok(())
    }

    pub(super) fn check_creation_effort(
        backend: &str,
        model: &str,
        effort: &str,
        file: &toml::Table,
    ) -> Result<(), NotMade> {
        // Antigravity over ACP sets its effort as the conversation's thinking level, apart from
        // its model: only the `agy` card folds it into a model's name.
        if backend == "agy"
            && !effort.is_empty()
            && (!model.is_empty()
                || crate::owner::text_at(file, &["agents", "agy_model"]).is_some())
        {
            let why = "AGY model-specific effort compatibility is unknown";
            return Err(Told::new(400, why, why).into());
        }
        Ok(())
    }
}
