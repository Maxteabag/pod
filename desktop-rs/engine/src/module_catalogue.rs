//! The selected Host's owner catalogue, independent of the Desktop feature preset.

use clarp_core::json::Object;
use clarp_net::modules::{CAPABILITY, JanitorPatch, Management, ModuleCatalogue, ModuleManifest};
use serde_json::Value;

use crate::{Change, Engine};

#[derive(Debug, PartialEq, Eq)]
enum Request {
    List,
    Detail(String),
    Write(String),
}

#[derive(Default)]
pub struct Modules {
    pub offered: Option<bool>,
    pub catalogue: Vec<ModuleManifest>,
    pub catalogue_loaded: bool,
    pub selected: Option<String>,
    pub error: String,
    pub saved: u64,
    sequence: u64,
    pending: Option<(String, Request)>,
}

impl Modules {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn detail(&self) -> Option<&ModuleManifest> {
        let id = self.selected.as_deref()?;
        self.catalogue.iter().find(|module| module.id == id)
    }
}

impl Engine {
    pub fn modules(&self) -> &Modules {
        &self.module_catalogue
    }

    pub(crate) fn reset_module_catalogue(&mut self) {
        self.module_catalogue = Modules {
            sequence: self.module_catalogue.sequence,
            ..Modules::default()
        };
        self.changes.push(Change::Modules);
    }

    pub(crate) fn note_module_capability(&mut self, info: &Object) {
        let offered = info
            .get("contract")
            .and_then(|contract| contract.pointer("/features/first_class_modules"))
            .is_some()
            || info
                .get("capabilities")
                .and_then(|caps| caps.get("features"))
                .and_then(Value::as_array)
                .is_some_and(|features| features.iter().any(|f| f.as_str() == Some(CAPABILITY)));
        if self.module_catalogue.offered != Some(offered) {
            self.reset_module_catalogue();
            self.module_catalogue.offered = Some(offered);
        }
    }

    fn begin_module_request(&mut self, request: Request) -> Option<String> {
        let state = &mut self.module_catalogue;
        if state.offered != Some(true) || state.busy() || !self.connected {
            return None;
        }
        state.sequence += 1;
        let tag = format!("module-catalogue:{}", state.sequence);
        state.pending = Some((tag.clone(), request));
        state.error.clear();
        self.changes.push(Change::Modules);
        Some(tag)
    }

    pub fn load_module_catalogue(&mut self) {
        if let Some(tag) = self.begin_module_request(Request::List) {
            self.module_catalogue.selected = None;
            self.api.list_modules(&tag);
        }
    }

    pub fn read_module_detail(&mut self, id: &str) {
        if self
            .module_catalogue
            .catalogue
            .iter()
            .any(|module| module.id == id)
            && let Some(tag) = self.begin_module_request(Request::Detail(id.to_owned()))
        {
            self.module_catalogue.selected = Some(id.to_owned());
            self.api.read_module(&tag, id);
        }
    }

    /// Turns a module on or off, from its own page or from the list.
    pub fn toggle_module_installation(&mut self, id: &str) {
        let state = &self.module_catalogue;
        let Some(module) = state
            .detail()
            .into_iter()
            .chain(&state.catalogue)
            .find(|module| module.id == id)
        else {
            return;
        };
        if !module.policy_available
            || matches!(
                module.org_policy.management,
                Management::OrgRequired | Management::OrgBlocked
            )
        {
            return;
        }
        let enabled = !module.desired_enabled;
        if let Some(tag) = self.begin_module_request(Request::Write(id.to_owned())) {
            self.api.set_module_installed(&tag, id, enabled);
        }
    }

    pub fn update_module_janitor(&mut self, id: &str, janitor: &str, patch: Option<JanitorPatch>) {
        let Some(module) = self
            .module_catalogue
            .detail()
            .filter(|module| module.id == id)
        else {
            return;
        };
        if !module.policy_available
            || module.org_policy.management == Management::OrgBlocked
            || !module.janitors.iter().any(|row| row.id == janitor)
        {
            return;
        }
        if let Some(patch) = patch {
            let mut value = serde_json::to_value(patch).expect("typed janitor patch");
            let fields = value.as_object_mut().expect("janitor patch object");
            fields.retain(|name, _| !module.org_policy.locked_fields.contains(name));
            if fields.is_empty() {
                return;
            }
            if let Some(tag) = self.begin_module_request(Request::Write(id.to_owned())) {
                self.api.patch_module_janitor(&tag, id, janitor, value);
            }
        } else if let Some(tag) = self.begin_module_request(Request::Write(id.to_owned())) {
            self.api.reset_module_janitor(&tag, id, janitor);
        }
    }

    fn take_module_request(&mut self, tag: &str) -> Option<Request> {
        let state = &mut self.module_catalogue;
        if state
            .pending
            .as_ref()
            .is_some_and(|(current, _)| current == tag)
        {
            self.changes.push(Change::Modules);
            return state.pending.take().map(|(_, request)| request);
        }
        None
    }

    pub(crate) fn module_catalogue_json(&mut self, tag: &str, object: &Object) -> bool {
        if !tag.starts_with("module-catalogue:") {
            return false;
        }
        let Some(request) = self.take_module_request(tag) else {
            return true;
        };
        let state = &mut self.module_catalogue;
        let response = Value::Object(object.clone());
        let accepted = match request {
            Request::List => serde_json::from_value::<ModuleCatalogue>(response)
                .map(|catalogue| {
                    state.catalogue = catalogue.modules;
                    state.catalogue_loaded = true;
                })
                .is_ok(),
            Request::Detail(ref id) | Request::Write(ref id) => {
                if let Ok(manifest) = serde_json::from_value::<ModuleManifest>(response)
                    && manifest.id == *id
                    && let Some(row) = state.catalogue.iter_mut().find(|module| module.id == *id)
                {
                    *row = manifest;
                    if matches!(request, Request::Write(_)) {
                        state.saved += 1;
                    }
                    true
                } else {
                    false
                }
            }
        };
        if !accepted {
            state.error = clarp_core::tr!("The list of modules could not be read.");
        }
        true
    }

    pub(crate) fn module_catalogue_failure(
        &mut self,
        tag: &str,
        detail: &str,
        status: u16,
    ) -> bool {
        if !tag.starts_with("module-catalogue:") {
            return false;
        }
        if let Some(request) = self.take_module_request(tag) {
            let state = &mut self.module_catalogue;
            if status == 404 && request == Request::List {
                state.offered = Some(false);
                state.catalogue.clear();
            } else {
                state.error = detail.to_owned();
            }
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
    fn reconnect_reads_server_info_and_discovers_the_upgraded_catalogue() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::time::{Duration, Instant};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let mut engine = engine(base_url.clone());
        engine.api.set_endpoint(url::Url::parse(&base_url).unwrap(), "");
        let old = json!({"contract": {"host": 256}});
        engine.note_module_capability(old.as_object().unwrap());
        engine.server_info_loaded = true;
        engine.invalidate_notification_features();
        engine.handle_sse(clarp_net::SseSignal::Connected(true));

        let current = json!({"contract": {"host": 257, "features": {"first_class_modules": 257}}});
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while engine.modules().offered != Some(true) {
            assert!(
                Instant::now() < deadline,
                "reconnect did not read upgraded capabilities"
            );
            if let Ok((mut stream, _)) = listener.accept() {
                stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut reader = BufReader::new(&stream);
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                for line in reader.lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                let body = if request.starts_with("GET /server-info ") {
                    current.to_string()
                } else {
                    "{}".into()
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            engine.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn module_catalogue_support_is_capability_gated_and_old_replies_are_retired() {
        let mut engine = engine("http://127.0.0.1:1".into());
        let old = json!({"contract": {"host": 999}});
        engine.note_module_capability(old.as_object().unwrap());
        assert_eq!(engine.modules().offered, Some(false));
        engine.connected = true;
        assert!(engine.begin_module_request(Request::List).is_none());

        let current = json!({"contract": {"host": 257, "features": {"first_class_modules": 257}}});
        engine.note_module_capability(current.as_object().unwrap());
        let old_tag = engine.begin_module_request(Request::List).unwrap();
        assert!(engine.begin_module_request(Request::List).is_none());
        engine.reset_module_catalogue();
        engine.note_module_capability(current.as_object().unwrap());
        let current_tag = engine.begin_module_request(Request::List).unwrap();
        assert_ne!(old_tag, current_tag);
        assert!(engine.module_catalogue_failure(&old_tag, "stale failure", 403));
        assert!(engine.modules().busy());
        assert!(engine.modules().error.is_empty());

        let payload = json!({"modules": []});
        assert!(engine.module_catalogue_json(&current_tag, payload.as_object().unwrap()));
        assert!(!engine.modules().busy());
    }
}
