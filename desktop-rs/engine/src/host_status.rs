//! The Host status the settings surface shows (the Qt controller's
//! `loadSettingsStatus`): diagnostics, speech to text, and the voice
//! providers, with commands to change voice routing and Host transcription
//! settings (engine selection + live streaming toggle).

use clarp_core::features::FeatureDataRequirement;
use clarp_core::json::Object;
use clarp_core::transcription::{
    LEGACY_PROVIDERS_PATH, SETTINGS_PATH, TranscriptionCapabilities, TranscriptionFeatures,
    should_use_live,
};
use serde_json::{Value, json};

use crate::{Change, Engine};

#[derive(Debug, Default)]
pub(crate) struct HostStatus {
    generation: u64,
    pending: i32,
    diagnostics: Object,
    transcription: Object,
    transcription_features: TranscriptionFeatures,
    transcription_caps: TranscriptionCapabilities,
    pending_transcription_engine: Option<String>,
    pending_live_streaming: Option<bool>,
    tts: Object,
    oracle_voice: Object,
    oracle_supported: bool,
    oracle_generation: u64,
    oracle_saving: bool,
}

impl Engine {
    /// Clears Host-derived status and transcription capabilities on reconnect.
    pub(crate) fn reset_host_status(&mut self) {
        self.host_status.generation += 1;
        self.host_status.pending = 0;
        self.host_status.diagnostics.clear();
        self.host_status.transcription.clear();
        self.host_status.transcription_features = TranscriptionFeatures::default();
        self.host_status.transcription_caps = TranscriptionCapabilities::default();
        self.host_status.pending_transcription_engine = None;
        self.host_status.pending_live_streaming = None;
        self.host_status.tts.clear();
        self.host_status.oracle_voice.clear();
        self.host_status.oracle_supported = false;
        self.host_status.oracle_generation += 1;
        self.host_status.oracle_saving = false;
    }

    /// Reads transcription feature flags (`transcription_gemini`, `live_transcription`)
    /// from `/server-info` and fetches `/transcription-capabilities` automatically
    /// when live or Gemini transcription is advertised and the Voice feature is active.
    pub(crate) fn transcription_server_info(&mut self, info: &Object) {
        let features = TranscriptionFeatures::from_server_info(info);
        self.host_status.transcription_features = features;
        if (features.live || features.gemini)
            && self.has_data_requirement(FeatureDataRequirement::TranscriptionCapabilities)
        {
            let generation = self.host_status.generation;
            self.api.get(
                &format!("transcription-caps:{generation}"),
                "/transcription-capabilities",
                &[],
            );
        }
        self.changes.push(Change::HostStatus);
    }

    pub(crate) fn oracle_voice_server_info(&mut self, advertised: bool) {
        let available = advertised && self.module_enabled(clarp_core::modules::ClarpModule::Oracle);
        if available == self.host_status.oracle_supported {
            return;
        }
        self.host_status.oracle_supported = available;
        if available {
            self.load_oracle_voice();
        } else {
            self.host_status.oracle_voice.clear();
            self.host_status.oracle_generation += 1;
            self.host_status.oracle_saving = false;
            self.changes.push(Change::HostStatus);
        }
    }

    fn load_oracle_voice(&mut self) {
        if !self.host_status.oracle_supported || self.host_status.oracle_saving {
            return;
        }
        self.host_status.oracle_generation += 1;
        let tag = format!("oracle-voice:{}", self.host_status.oracle_generation);
        self.api.get(&tag, "/oracle/voice-provider", &[("provider_models", "1")]);
    }

    pub fn oracle_voice_status(&self) -> &Object {
        &self.host_status.oracle_voice
    }

    pub fn set_oracle_voice(&mut self, choice: &str) {
        let (provider, model) = choice.split_once('/').map_or((choice, None), |(p, m)| (p, Some(m)));
        let mut body = json!({"provider":provider});
        if let Some(model) = model {
            body["model"] = json!(model);
        }
        self.save_oracle_voice("/oracle/voice-provider?provider_models=1", body);
    }

    pub fn set_oracle_muse_voice(&mut self, voice: &str) {
        if self.host_status.oracle_voice.get("selected").and_then(Value::as_str) == Some("muse") {
            self.save_oracle_voice("/oracle/voice-provider?provider_models=1", json!({"provider":"muse","voice":voice}));
        }
    }

    pub fn set_oracle_muse_key(&mut self, key: &str) {
        if self.host_status.oracle_voice.get("muse_key_configurable").and_then(Value::as_bool) == Some(true) {
            self.save_oracle_voice("/oracle/muse-key", json!({"api_key":key}));
        }
    }

    fn save_oracle_voice(&mut self, route: &str, body: Value) {
        if !self.host_status.oracle_supported || self.host_status.oracle_saving {
            return;
        }
        self.host_status.oracle_saving = true;
        self.host_status.oracle_generation += 1;
        let tag = format!("oracle-voice:{}", self.host_status.oracle_generation);
        self.api.put_json(&tag, route, body);
    }

    /// Asks the Host for status routes whose modules are enabled; older answers are ignored.
    pub fn load_host_status(&mut self) {
        self.load_oracle_voice();
        let need_transcription = self.has_data_requirement(FeatureDataRequirement::TranscriptionCapabilities);
        let need_tts = self.has_data_requirement(FeatureDataRequirement::VoicePlayback);
        let status = &mut self.host_status;
        status.generation += 1;
        status.pending = 1 + i32::from(need_transcription) + i32::from(need_tts);
        if !need_transcription {
            status.transcription.clear();
            status.transcription_caps = TranscriptionCapabilities::default();
        }
        if !need_tts {
            status.tts.clear();
        }
        let generation = status.generation;
        self.changes.push(Change::HostStatus);
        self.api.get(&format!("settings-status:{generation}:diagnostics"), "/diagnostics/health", &[]);
        if need_transcription {
            self.api.get(&format!("settings-status:{generation}:transcription"), "/transcription-capabilities", &[]);
        }
        if need_tts {
            self.api.get(&format!("settings-status:{generation}:tts"), "/tts/providers", &[]);
        }
    }

    pub fn host_status_loading(&self) -> bool {
        self.host_status.pending > 0
    }
    pub fn diagnostics_health(&self) -> &Object {
        &self.host_status.diagnostics
    }
    pub fn transcription_capabilities(&self) -> &Object {
        &self.host_status.transcription
    }
    pub fn parsed_transcription_capabilities(&self) -> &TranscriptionCapabilities {
        &self.host_status.transcription_caps
    }
    pub fn transcription_features(&self) -> TranscriptionFeatures {
        self.host_status.transcription_features
    }
    /// True when the active Host advertises `live_transcription`, supports
    /// live streaming, and has `live_streaming_enabled` turned on.
    pub fn live_transcription_active(&self) -> bool {
        should_use_live(
            self.host_status.transcription_features,
            &self.host_status.transcription_caps,
        )
    }
    /// WebSocket path for live streaming transcription (defaults to `/transcribe/live`).
    pub fn live_transcription_path(&self) -> &str {
        &self.host_status.transcription_caps.live_streaming_path
    }
    pub fn tts_provider_status(&self) -> &Object {
        &self.host_status.tts
    }

    /// Updates the Host's default batch transcription engine (e.g.
    /// `google:gemini-transcribe-1` or `google:gemini-transcribe-1-smart`).
    pub fn set_transcription_engine(&mut self, engine_id: &str) {
        let engine_id = engine_id.trim();
        if engine_id.is_empty()
            || !self.has_data_requirement(FeatureDataRequirement::TranscriptionCapabilities)
            || self.host_status.pending_transcription_engine.is_some()
        {
            return;
        }
        let previous = self.host_status.transcription_caps.engine.clone();
        self.host_status.pending_transcription_engine = Some(previous);
        self.host_status.transcription_caps.engine = engine_id.to_owned();
        self.host_status
            .transcription
            .insert("engine".into(), Value::String(engine_id.to_owned()));
        self.host_status.pending += 1;
        self.changes.push(Change::HostStatus);
        let path = if self.host_status.transcription_features.gemini
            || self.host_status.transcription_features.live
        {
            SETTINGS_PATH
        } else {
            LEGACY_PROVIDERS_PATH
        };
        self.api.post_json(
            "settings-action:transcription-engine",
            path,
            json!({ "engine": engine_id }),
            None,
        );
    }

    /// Toggles `transcription.live_streaming` on the active Host via
    /// `POST /transcription-settings` (`{"live_streaming": bool}`).
    pub fn set_live_streaming_enabled(&mut self, enabled: bool) {
        if !self.has_data_requirement(FeatureDataRequirement::TranscriptionCapabilities)
            || self.host_status.pending_live_streaming.is_some()
        {
            return;
        }
        let previous = self.host_status.transcription_caps.live_streaming_enabled;
        self.host_status.pending_live_streaming = Some(previous);
        self.host_status.transcription_caps.live_streaming_enabled = enabled;
        self.host_status
            .transcription
            .insert("live_streaming_enabled".into(), Value::Bool(enabled));
        self.host_status.pending += 1;
        self.changes.push(Change::HostStatus);
        self.api.post_json(
            "settings-action:live-streaming",
            SETTINGS_PATH,
            json!({ "live_streaming": enabled }),
            None,
        );
    }

    /// Routes speech to `provider`, falling back to `fallback` ("none" when
    /// empty).
    pub fn set_tts_providers(&mut self, provider: &str, fallback: &str, voice: &str) {
        let provider = provider.trim();
        if provider.is_empty() || !self.has_data_requirement(FeatureDataRequirement::VoicePlayback) {
            return;
        }
        let fallback = if fallback.trim().is_empty() { "none" } else { fallback.trim() };
        self.host_status.pending += 1;
        self.changes.push(Change::HostStatus);
        let body = json!({"provider": provider, "fallback": fallback, "voice": voice.trim()});
        self.api.post_json("settings-action:tts", "/tts/providers", body, None);
    }

    fn apply_transcription_capabilities(&mut self, object: &Object) {
        self.host_status.transcription = object.clone();
        self.host_status.transcription_caps = TranscriptionCapabilities::from_json(object);
    }

    fn refresh_transcription_capabilities_quietly(&mut self) {
        if self.has_data_requirement(FeatureDataRequirement::TranscriptionCapabilities) {
            let generation = self.host_status.generation;
            self.api.get(
                &format!("transcription-caps:{generation}"),
                "/transcription-capabilities",
                &[],
            );
        }
    }

    /// True when `tag` was a Host status reply.
    pub(crate) fn host_status_json(&mut self, tag: &str, object: &Object) -> bool {
        if let Some(generation) = tag.strip_prefix("oracle-voice:") {
            if generation.parse::<u64>().ok() == Some(self.host_status.oracle_generation) {
                self.host_status.oracle_voice = object.clone();
                self.host_status.oracle_saving = false;
                self.changes.push(Change::HostStatus);
            }
            return true;
        }
        if let Some(generation) = tag.strip_prefix("transcription-caps:") {
            if generation.parse::<u64>().ok() == Some(self.host_status.generation) {
                self.apply_transcription_capabilities(object);
                self.changes.push(Change::HostStatus);
            }
            return true;
        }
        if let Some(rest) = tag.strip_prefix("settings-status:") {
            let (generation, kind) = rest.split_once(':').unwrap_or((rest, ""));
            if generation.parse::<u64>().ok() == Some(self.host_status.generation) {
                match kind {
                    "diagnostics" => self.host_status.diagnostics = object.clone(),
                    "transcription" => self.apply_transcription_capabilities(object),
                    "tts" => self.host_status.tts = object.clone(),
                    other => eprintln!("Engine: unknown Host status part {other}"),
                }
                self.host_status.pending = (self.host_status.pending - 1).max(0);
                self.changes.push(Change::HostStatus);
            }
            return true;
        }
        if tag == "settings-action:tts" {
            self.host_status.tts = object.clone();
            self.host_status.pending = (self.host_status.pending - 1).max(0);
            self.changes.push(Change::HostStatus);
            return true;
        }
        if tag == "settings-action:transcription-engine" {
            self.host_status.pending_transcription_engine = None;
            self.host_status.transcription_caps.apply_settings_reply(object);
            let current = self.host_status.transcription_caps.engine.clone();
            if !current.is_empty() {
                self.host_status
                    .transcription
                    .insert("engine".into(), Value::String(current));
            }
            self.host_status.pending = (self.host_status.pending - 1).max(0);
            self.changes.push(Change::HostStatus);
            self.refresh_transcription_capabilities_quietly();
            return true;
        }
        if tag == "settings-action:live-streaming" {
            self.host_status.pending_live_streaming = None;
            self.host_status.transcription_caps.apply_settings_reply(object);
            let enabled = self.host_status.transcription_caps.live_streaming_enabled;
            self.host_status
                .transcription
                .insert("live_streaming_enabled".into(), Value::Bool(enabled));
            self.host_status.pending = (self.host_status.pending - 1).max(0);
            self.changes.push(Change::HostStatus);
            self.refresh_transcription_capabilities_quietly();
            return true;
        }
        false
    }

    pub(crate) fn host_status_failed(&mut self, tag: &str, detail: &str) -> bool {
        if let Some(generation) = tag.strip_prefix("oracle-voice:") {
            if generation.parse::<u64>().ok() == Some(self.host_status.oracle_generation)
                && std::mem::take(&mut self.host_status.oracle_saving)
            {
                self.set_error(detail);
            }
            return true;
        }
        if tag.starts_with("transcription-caps:") {
            return true;
        }
        if let Some(rest) = tag.strip_prefix("settings-status:") {
            if rest.split(':').next().and_then(|g| g.parse::<u64>().ok()) == Some(self.host_status.generation) {
                self.host_status.pending = (self.host_status.pending - 1).max(0);
                self.changes.push(Change::HostStatus);
            }
            return true;
        }
        if tag == "settings-action:tts" {
            self.host_status.pending = (self.host_status.pending - 1).max(0);
            self.changes.push(Change::HostStatus);
            self.set_error(detail);
            return true;
        }
        if tag == "settings-action:transcription-engine" {
            if let Some(previous) = self.host_status.pending_transcription_engine.take() {
                self.host_status.transcription_caps.engine = previous.clone();
                self.host_status
                    .transcription
                    .insert("engine".into(), Value::String(previous));
            }
            self.host_status.pending = (self.host_status.pending - 1).max(0);
            self.changes.push(Change::HostStatus);
            self.set_error(detail);
            return true;
        }
        if tag == "settings-action:live-streaming" {
            if let Some(previous) = self.host_status.pending_live_streaming.take() {
                self.host_status.transcription_caps.live_streaming_enabled = previous;
                self.host_status
                    .transcription
                    .insert("live_streaming_enabled".into(), Value::Bool(previous));
            }
            self.host_status.pending = (self.host_status.pending - 1).max(0);
            self.changes.push(Change::HostStatus);
            self.set_error(detail);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oracle_voice_replies_are_scoped_to_the_current_host_and_write() {
        let mut engine = Engine::new(
            crate::Config {
                base_url: "http://127.0.0.1:1".into(),
                token: "fixture".into(),
                settings: clarp_core::settings::Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap();
        engine.oracle_voice_server_info(false);
        engine.set_oracle_voice("gemini/gemini-live-1");
        assert!(!engine.host_status.oracle_saving);

        engine.oracle_voice_server_info(true);
        let read = format!("oracle-voice:{}", engine.host_status.oracle_generation);
        engine.set_oracle_voice("gemini/gemini-live-duplex-1");
        assert!(engine.host_status.oracle_saving);
        let write = format!("oracle-voice:{}", engine.host_status.oracle_generation);
        let old = json!({"selected":"openai"});
        engine.host_status_json(&read, old.as_object().unwrap());
        assert!(engine.oracle_voice_status().is_empty());
        let new = json!({"selected":"gemini","gemini":{"model":"gemini-live-duplex-1"}});
        engine.host_status_json(&write, new.as_object().unwrap());
        assert_eq!(engine.oracle_voice_status(), new.as_object().unwrap());
        assert!(!engine.host_status.oracle_saving);

        engine.reset_host_status();
        engine.host_status_json(&write, new.as_object().unwrap());
        assert!(engine.oracle_voice_status().is_empty());
    }
}
