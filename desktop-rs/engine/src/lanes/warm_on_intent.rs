//! The Host told that the user began to write or dictate to an agent (feature
//! `agent_warm_on_intent`, Rust Host contract 347, docs/protocol.md), so that
//! the agent's tool can start before the message comes. Asked as a draft
//! begins or a recording starts, never at the keys after it, and at most once
//! in `COOLDOWN` for each agent. Nothing of the draft is sent, and nothing is
//! shown of the answer.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use clarp_core::chat_key::Session;
use clarp_core::json::Object;
use serde_json::{Value, json};

use crate::Engine;

/// The feature in `/server-info`.
const FEATURE: &str = "agent_warm_on_intent";
const COOLDOWN: Duration = Duration::from_secs(60);
pub(crate) const TAG: &str = "warm-on-intent";

#[derive(Default)]
pub(crate) struct WarmOnIntent {
    offered: bool,
    asked: RefCell<HashMap<String, Instant>>,
}

impl WarmOnIntent {
    /// Whether to ask for `session` now.
    fn asks(&self, session: &str, now: Instant) -> bool {
        if !self.offered || session.is_empty() {
            return false;
        }
        let mut asked = self.asked.borrow_mut();
        asked.retain(|_, last| now.duration_since(*last) < COOLDOWN);
        if asked.contains_key(session) {
            return false;
        }
        asked.insert(session.to_owned(), now);
        true
    }
}

impl Engine {
    /// The user began to write or dictate to `session`. Nothing for a
    /// teammate's chat, which no Host hears of.
    pub fn warm_on_intent(&self, session: &Session) {
        on_peer!(self.peer_ref(session), |engine, local| engine.warm_on_intent(local));
        if self.connected && self.lanes.warming.asks(session, Instant::now()) {
            let path = format!("/agents/{}/warm", clarp_core::endpoint::percent_encode_segment(session));
            self.api.post_json(TAG, &path, json!({}), Some(Duration::from_secs(5)));
        }
    }

    /// `/server-info` answered.
    pub(crate) fn warm_on_intent_server_info(&mut self, info: &Object) {
        self.lanes.warming.offered = info
            .get("capabilities")
            .and_then(|c| c.get("features"))
            .and_then(Value::as_array)
            .is_some_and(|features| features.iter().any(|f| f.as_str() == Some(FEATURE)));
    }
}

#[cfg(test)]
mod tests {
    use clarp_core::chat_key::{ChatKey, UserId};
    use clarp_core::org_client::OrgKey;

    use super::*;

    fn agent(session: &str) -> ChatKey {
        ChatKey::Agent(Session::new(session))
    }

    #[test]
    fn a_host_is_asked_once_a_minute_for_each_agent_and_only_where_it_offers_it() {
        let start = Instant::now();
        let mut warming = WarmOnIntent::default();
        assert!(!warming.asks("ada", start), "an older Host is never asked");
        warming.offered = true;
        assert!(warming.asks("ada", start));
        assert!(!warming.asks("ada", start + Duration::from_secs(59)));
        assert!(warming.asks("bella", start + Duration::from_secs(1)), "another chat is its own");
        assert!(warming.asks("ada", start + COOLDOWN));
        assert!(!warming.asks("", start));
    }

    /// What a Host hears of a user who types, clears and types again: one
    /// request, with none of their words, and none before it offers this.
    #[test]
    fn typing_sends_one_request_without_a_word_of_the_draft() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let mut engine = Engine::new(
            crate::Config {
                base_url: base_url.clone(),
                token: String::new(),
                settings: clarp_core::settings::Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap();
        engine.api.set_endpoint(url::Url::parse(&base_url).unwrap(), "");
        engine.connected = true;
        engine.set_draft(&agent("bella"), "typed-to-an-older-host");
        let info = json!({"capabilities": {"features": [FEATURE]}});
        engine.warm_on_intent_server_info(info.as_object().unwrap());
        for text in ["s", "secret-dr", "secret-draft", "", "secret-again"] {
            engine.set_draft(&agent("ada"), text);
        }
        engine.warm_on_intent(&Session::new("ada"));
        let bob = ChatKey::Teammate { org: OrgKey::new("org-alpha", "https://org-alpha.example.test"), user: UserId::new("usr_bob").unwrap() };
        engine.set_draft(&bob, "secret-to-bob");
        // How the window names the chat with bob, where somebody dictates.
        engine.warm_on_intent(&Session::new("teammate:1"));

        let mut heard = Vec::new();
        let until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < until {
            if let Ok((mut stream, _)) = listener.accept() {
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
                let mut said = Vec::new();
                let _ = stream.read_to_end(&mut said);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
                heard.push(String::from_utf8_lossy(&said).into_owned());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(heard.len(), 1, "{heard:?}");
        assert!(heard[0].starts_with("POST /agents/ada/warm "), "{heard:?}");
        assert!(heard[0].ends_with("\r\n\r\n{}"), "{heard:?}");
    }
}
