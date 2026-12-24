//! The assignment is an Org capability. Never infer its origin from a Host
//! label, pass a Host token to Org, or fall back to /send after an edge POST.
use crate::{Engine, Message};
use clarp_core::host_down::Reason;
use clarp_core::json::Object;
use clarp_core::org_client::{OrgConfig, ProvisionedManagedHost, org_credential_key};
use clarp_core::settings::normalized_base_url;
use clarp_net::{credentials::Backend, edge_unconfirmed as unconfirmed, org::OrgHttpClient};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

// i18n: chat, why a message to an agent on an organization computer was not sent
fn sign_in() -> String {
    clarp_core::tr!("Sign in to the organization to send messages.")
}

#[derive(Default)]
pub(super) struct Edge {
    session: Option<OrgConfig>,
    last: Option<(String, Instant)>,
    peer_keyring: bool,
    pub(super) pending: std::collections::HashSet<String>,
}

pub(super) struct Update {
    base: String,
    client: String,
    scope: Option<Scope>,
    counter: u64,
    result: Result<Progress, String>,
}

enum Progress {
    Pending(&'static str),
    Delivered(Object),
}

#[derive(Clone, PartialEq)]
struct Scope {
    origin: String,
    member: String,
    device: String,
    host: String,
}

struct Route {
    host: String,
    config: OrgConfig,
    store: Option<Backend>,
}

impl Route {
    fn scope(&self) -> Scope {
        Scope {
            origin: self.config.effective_base_url(),
            member: self.config.user_id.clone(),
            device: self.config.device_id.clone(),
            host: self.host.clone(),
        }
    }

    async fn client(&mut self) -> Result<OrgHttpClient, String> {
        if !self.config.has_session()
            && let Some(store) = &self.store
        {
            let key = org_credential_key(&self.config.effective_base_url());
            self.config.apply_secrets_json(&store.lookup(&key).await);
        }
        if !self.config.has_session() {
            return Err(sign_in());
        }
        Ok(OrgHttpClient::from_config(&self.config))
    }
}

fn key(base: &str) -> String {
    format!("managedEdge/{base}")
}

impl Engine {
    pub fn set_edge_session(&mut self, config: Option<&OrgConfig>) {
        self.edge.session = config.map(|cfg| OrgConfig {
            base_url: cfg.base_url.clone(),
            user_id: cfg.user_id.clone(),
            device_id: cfg.device_id.clone(),
            access_token: cfg.access_token.clone(),
            ..Default::default()
        });
        for peer in &mut self.peers.list {
            // Peer engines have a snapshot of settings. A sign-out must
            // invalidate it even while the OS keyring deletion is pending.
            peer.engine.edge.session = Some(self.edge.session.clone().unwrap_or_default());
        }
    }

    pub(super) fn inherit_edge(&mut self, primary: &Engine) {
        self.edge.session = primary.edge.session.clone();
        self.edge.peer_keyring = primary.keyring;
    }

    pub fn bind_workspace(&mut self, assignment: &ProvisionedManagedHost, cfg: &OrgConfig) {
        let setting = key(&normalized_base_url(&assignment.host_url));
        if !assignment.host_mode.is_managed()
            || !assignment.intent_buffered_wake
            || assignment.host_id.is_empty()
            || cfg.user_id.is_empty()
        {
            self.settings.remove(&setting);
            return;
        }
        self.set_edge_session(Some(cfg));
        self.settings.set(
            &setting,
            json!({
                "host":assignment.host_id, "origin":cfg.effective_base_url(), "member":cfg.user_id
            }),
        );
        self.edge.last = None;
    }

    pub(super) fn edge_configured(&self) -> bool {
        self.settings.get(&key(&self.base_url)).is_some()
            && self
                .saved_hosts()
                .iter()
                .any(|h| h.url == self.base_url && h.is_managed())
    }

    fn edge_route(&self) -> Option<Route> {
        let binding = self.settings.get(&key(&self.base_url))?;
        let mut config = OrgConfig::load(&self.settings);
        if binding["origin"] != config.effective_base_url() || binding["member"] != config.user_id {
            return None;
        }
        if let Some(current) = &self.edge.session {
            if current.effective_base_url() != config.effective_base_url()
                || current.user_id != config.user_id
                || current.device_id != config.device_id
            {
                return None;
            }
            config.access_token.clone_from(&current.access_token);
        }
        Some(Route {
            host: binding["host"].as_str()?.to_owned(),
            config,
            store: (self.keyring || self.edge.peer_keyring)
                .then(|| Backend::from_settings(&self.settings)),
        })
    }

    pub fn can_buffer_chat(&self, session: &str, reason: Reason) -> bool {
        on_peer!(self.peer_ref(session), |engine, local| engine
            .can_buffer_chat(local, reason));
        matches!(
            reason,
            Reason::HostAsleep | Reason::ServerStopped | Reason::Unknown
        ) && self.edge_configured()
            && self.edge_route().is_some()
    }

    pub(super) fn wake_chat(&mut self, session: &str) {
        on_peer!(self.peer_mut(session), |engine, _local| engine
            .wake_workspace());
        self.wake_workspace();
    }

    pub(super) fn wake_workspace(&mut self) {
        if self.edge.last.as_ref().is_some_and(|(base, when)| {
            base == &self.base_url && when.elapsed() < Duration::from_secs(30)
        }) || !self.edge_configured()
        {
            return;
        }
        let Some(mut route) = self.edge_route() else {
            return;
        };
        self.edge.last = Some((self.base_url.clone(), Instant::now()));
        self.runtime.spawn(async move {
            if let Ok(client) = route.client().await {
                let _ = client.wake_intent(&route.host).await;
            }
        });
    }

    /// Live chats retain direct delivery. Reconnecting mid-flush must
    /// neither overtake an older send nor bypass a previous edge decision.
    pub(super) fn should_buffer(&self, session: &str, client: &str) -> bool {
        if !self.edge_configured() {
            return false;
        }
        !self.connected
            || self.outage_active()
            || self
                .deliveries
                .iter()
                .any(|(key, (owner, _))| owner == session && self.edge.pending.contains(key))
            || self.conversations.get(session).is_some_and(|chat| {
                chat.index_of(&format!("u-{client}"))
                    .is_some_and(|row| chat.rows()[row].send_state == "edge_unconfirmed")
            })
    }

    pub(super) fn send_via_edge(
        &mut self,
        session: &str,
        client: String,
        body: Value,
        counter: u64,
    ) {
        self.edge.pending.insert(client.clone());
        self.with_conversation(session, |c| c.edge_progress(&client, "waking"));
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let base = self.base_url.clone();
        let route = self.edge_route();
        let scope = route.as_ref().map(Route::scope);
        self.runtime.spawn(async move {
            let post = |result| {
                if sender
                    .send(Message::Edge(Update {
                        base: base.clone(),
                        client: client.clone(),
                        scope: scope.clone(),
                        counter,
                        result,
                    }))
                    .is_ok()
                {
                    wake();
                }
            };
            let send = async {
                let mut route = route.ok_or_else(sign_in)?;
                let api = route.client().await?;
                api.buffered_send(&route.host, body, |stage| {
                    post(Ok(Progress::Pending(stage)))
                })
                .await
                .map(Progress::Delivered)
            };
            let outcome = tokio::time::timeout(Duration::from_secs(240), send)
                .await
                .unwrap_or_else(|_| Err(unconfirmed()));
            post(outcome);
        });
    }

    pub(super) fn edge_update(&mut self, update: Update) {
        let Update {
            base,
            client,
            scope,
            counter,
            result,
        } = update;
        if base != self.base_url {
            return;
        }
        let Some((session, _)) = self
            .deliveries
            .get(&client)
            .filter(|(_, n)| *n == counter)
            .cloned()
        else {
            return;
        };
        let result = if scope == self.edge_route().as_ref().map(Route::scope) {
            result
        } else {
            Err(unconfirmed())
        };
        let tag = format!("send:{counter}:{client}");
        match result {
            Ok(Progress::Pending(stage)) => {
                self.with_conversation(&session, |c| c.edge_progress(&client, stage));
                // SQLite owns FIFO once the edge has committed this send.
                // Let the next rapid send become durable during the same boot.
                self.finish_send_in_flight(&session, &client);
            }
            Ok(Progress::Delivered(reply)) => {
                self.edge.pending.remove(&client);
                self.retry_stream_now();
                let status = if reply.get("queued") == Some(&Value::Bool(true)) {
                    "host_queued"
                } else {
                    "edge_delivered"
                };
                self.with_conversation(&session, |c| c.edge_progress(&client, status));
                self.handle_json(&tag, &reply);
            }
            Err(error) => {
                self.edge.pending.remove(&client);
                self.send_answered(&client);
                self.deliveries.remove(&client);
                self.with_conversation(&session, |c| {
                    // Losing contact with Org cannot prove the Host missed it.
                    c.edge_progress(&client, "edge_unconfirmed");
                    c.mark_delivery_failed_because(&client, &error);
                });
                self.finish_send_in_flight(&session, &client);
                if !self.has_active_sends() {
                    self.set_sending(false);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use clarp_core::settings::Settings;

    #[test]
    fn progress_is_scoped_to_the_assigned_account_host_and_current_send() {
        let base = "https://assigned.example.test";
        let mut cfg = OrgConfig {
            base_url: "https://org.example.test".into(),
            user_id: "member".into(),
            device_id: "device".into(),
            access_token: "secret".into(),
            ..Default::default()
        };
        let mut settings = Settings::in_memory();
        cfg.save(&mut settings);
        clarp_core::hosts::remember_with_mode(&mut settings, base, "Work", "managed", "Org");
        let mut engine = Engine::new(
            Config {
                base_url: base.into(),
                token: String::new(),
                settings,
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap();
        assert!(!engine.edge_configured());
        engine.bind_workspace(
            &ProvisionedManagedHost {
                host_id: "unique".into(),
                host_url: base.into(),
                intent_buffered_wake: true,
                host_mode: clarp_core::host_mode::HostMode::Managed,
                ..Default::default()
            },
            &cfg,
        );
        assert!(engine.can_buffer_chat("chat", Reason::HostAsleep));
        assert!(engine.should_buffer("chat", "client"));
        engine.connected = true;
        assert!(!engine.should_buffer("chat", "client"));
        assert!(!engine.can_buffer_chat("chat", Reason::AuthExpired));
        assert!(
            !engine
                .settings
                .values()
                .values()
                .any(|v| v.to_string().contains("secret"))
        );
        engine.ensure_conversation("chat");
        engine.with_conversation("chat", |c| c.add_optimistic("client", "words"));
        engine
            .deliveries
            .insert("client".into(), ("chat".into(), 7));
        engine.edge.pending.insert("client".into());
        let scope = engine.edge_route().map(|route| route.scope());
        let progress = |counter| Update {
            scope: scope.clone(),
            base: base.into(),
            client: "client".into(),
            counter,
            result: Ok(Progress::Pending("buffered_at_edge")),
        };
        engine.edge_update(progress(6));
        assert!(engine.conversations["chat"].rows()[0].send_state.is_empty());
        engine.edge_update(progress(7));
        let row = &engine.conversations["chat"].rows()[0];
        assert!(row.pending);
        assert_eq!(row.send_state, "buffered_at_edge");
        assert!(engine.should_buffer("chat", "next"));
        engine.reset_for_reconnect();
        assert!(engine.conversations["chat"].rows()[0].pending);
        assert!(engine.deliveries.contains_key("client"));
        cfg.user_id = "other".into();
        cfg.save(&mut engine.settings);
        assert!(engine.edge_route().is_none());
        let mut stale = progress(7);
        stale.result = Ok(Progress::Delivered(Object::new()));
        engine.edge_update(stale);
        let row = &engine.conversations["chat"].rows()[0];
        assert!(row.delivery_failed);
        assert_eq!(row.send_state, "edge_unconfirmed");
        assert!(engine.should_buffer("chat", "client"));
    }
}
