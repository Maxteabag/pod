//! Pulse Lab state, capability gating, and Host requests (`GET/PATCH /pulse-lab`).

use clarp_core::json::Object;
use clarp_net::pulse_lab::{CAPABILITY, PulseLabSnapshot, PulseLabTier};
use serde_json::Value;

use crate::{Change, Engine};

#[derive(Debug, PartialEq, Eq)]
enum Request {
    Load,
    Toggle(String),
    Refresh(String),
}

#[derive(Default)]
pub struct PulseLab {
    pub offered: Option<bool>,
    pub loaded: bool,
    pub usage_warning: String,
    pub default_backend: String,
    pub default_model: String,
    pub tiers: Vec<PulseLabTier>,
    pub error: String,
    sequence: u64,
    pending: Option<(String, Request)>,
}

impl PulseLab {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
}

impl Engine {
    pub fn pulse_lab(&self) -> &PulseLab {
        &self.pulse_lab
    }

    pub fn pulse_lab_offered(&self) -> bool {
        self.pulse_lab.offered == Some(true)
    }

    pub(crate) fn reset_pulse_lab(&mut self) {
        self.pulse_lab = PulseLab {
            sequence: self.pulse_lab.sequence,
            ..PulseLab::default()
        };
        self.changes.push(Change::PulseLab);
    }

    pub(crate) fn note_pulse_lab_capability(&mut self, info: &Object) {
        let offered = info
            .get("contract")
            .and_then(|contract| contract.pointer("/features/pulse_lab"))
            .is_some()
            || info
                .get("capabilities")
                .and_then(|caps| caps.get("features"))
                .and_then(Value::as_array)
                .is_some_and(|features| features.iter().any(|f| f.as_str() == Some(CAPABILITY)));
        if self.pulse_lab.offered != Some(offered) {
            self.reset_pulse_lab();
            self.pulse_lab.offered = Some(offered);
        }
    }

    fn begin_pulse_lab_request(&mut self, request: Request) -> Option<String> {
        let state = &mut self.pulse_lab;
        if state.offered != Some(true) || state.busy() || !self.connected {
            return None;
        }
        state.sequence += 1;
        let tag = format!("pulse-lab:{}", state.sequence);
        state.pending = Some((tag.clone(), request));
        state.error.clear();
        self.changes.push(Change::PulseLab);
        Some(tag)
    }

    pub fn load_pulse_lab(&mut self) {
        if let Some(tag) = self.begin_pulse_lab_request(Request::Load) {
            self.api.get_pulse_lab(&tag);
        }
    }

    pub fn toggle_pulse_lab_tier(&mut self, tier_id: &str) {
        let Some(current) = self
            .pulse_lab
            .tiers
            .iter()
            .find(|tier| tier.id == tier_id)
            .map(|tier| tier.enabled)
        else {
            return;
        };
        if let Some(tag) = self.begin_pulse_lab_request(Request::Toggle(tier_id.to_owned())) {
            self.api.patch_pulse_lab_enabled(&tag, tier_id, !current);
        }
    }

    pub fn refresh_pulse_lab_tier(&mut self, tier_id: &str) {
        if !self.pulse_lab.tiers.iter().any(|tier| tier.id == tier_id) {
            return;
        }
        if let Some(tag) = self.begin_pulse_lab_request(Request::Refresh(tier_id.to_owned())) {
            self.api.refresh_pulse_lab_tier(&tag, tier_id);
        }
    }

    fn take_pulse_lab_request(&mut self, tag: &str) -> Option<Request> {
        let state = &mut self.pulse_lab;
        if state
            .pending
            .as_ref()
            .is_some_and(|(current, _)| current == tag)
        {
            self.changes.push(Change::PulseLab);
            return state.pending.take().map(|(_, request)| request);
        }
        None
    }

    pub(crate) fn pulse_lab_json(&mut self, tag: &str, object: &Object) -> bool {
        if !tag.starts_with("pulse-lab:") {
            return false;
        }
        let Some(request) = self.take_pulse_lab_request(tag) else {
            return true;
        };
        let state = &mut self.pulse_lab;
        match request {
            Request::Load | Request::Toggle(_) => match PulseLabSnapshot::from_object(object) {
                Ok(snapshot) => {
                    state.loaded = true;
                    state.usage_warning = snapshot.usage_warning;
                    state.default_backend = snapshot.default_backend;
                    state.default_model = snapshot.default_model;
                    state.tiers = snapshot.tiers;
                    state.error.clear();
                }
                Err(err) => state.error = err,
            },
            Request::Refresh(tier_id) => {
                if let Some(tier) = state.tiers.iter_mut().find(|t| t.id == tier_id) {
                    tier.status = "running".to_owned();
                    tier.last_error = None;
                }
                state.error.clear();
            }
        }
        true
    }

    pub(crate) fn pulse_lab_failure(&mut self, tag: &str, detail: &str, _status: u16) -> bool {
        if !tag.starts_with("pulse-lab:") {
            return false;
        }
        if self.take_pulse_lab_request(tag).is_some() {
            self.pulse_lab.error = detail.to_owned();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_core::settings::Settings;
    use serde_json::json;

    fn engine(base_url: String) -> Engine {
        Engine::new(
            crate::Config {
                base_url,
                token: String::new(),
                settings: Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .expect("test engine")
    }

    #[test]
    fn pulse_lab_is_capability_gated_and_parses_snapshot() {
        let mut engine = engine("http://127.0.0.1:1".into());
        let old = json!({"contract": {"host": 290}});
        engine.note_pulse_lab_capability(old.as_object().unwrap());
        assert!(!engine.pulse_lab_offered());
        engine.connected = true;
        assert!(engine.begin_pulse_lab_request(Request::Load).is_none());

        let current = json!({"contract": {"host": 291, "features": {"pulse_lab": 291}}});
        engine.note_pulse_lab_capability(current.as_object().unwrap());
        assert!(engine.pulse_lab_offered());

        let tag = engine.begin_pulse_lab_request(Request::Load).unwrap();
        let payload = json!({
            "usage_warning": "Experimental raw-compute modes.",
            "default_backend": "agy",
            "default_model": "gemini-4-neon",
            "tiers": [{
                "id": "pulse",
                "dashboard_id": "pulse-briefing",
                "title": "Pulse",
                "icon": "waveform.path.ecg",
                "description": "Briefing",
                "how_it_works": "Synthesizes",
                "usage_tier": "moderate",
                "enabled": false,
                "interval_mins": 15,
                "backend": "agy",
                "model": "gemini-4-neon",
                "tokens_24h": 0,
                "status": "disabled"
            }]
        });
        assert!(engine.pulse_lab_json(&tag, payload.as_object().unwrap()));
        assert!(engine.pulse_lab().loaded);
        assert_eq!(engine.pulse_lab().tiers.len(), 1);
        assert!(!engine.pulse_lab().tiers[0].enabled);
        assert_eq!(engine.pulse_lab().default_model, "gemini-4-neon");
    }
}
