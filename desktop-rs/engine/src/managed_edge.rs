//! The assignment is an Org capability. Never infer its origin from a Host
//! label, pass a Host token to Org, or fall back to /send after an edge POST.
use crate::{Engine, Message};
use clarp_core::host_down::Reason;
use clarp_core::json::Object;
use clarp_core::org_client::{OrgConnection, OrgConnections, OrgKey, ProvisionedManagedHost};
use clarp_core::settings::normalized_base_url;
use clarp_net::{credentials::Backend, edge_unconfirmed as unconfirmed, org::OrgHttpClient, org_credentials};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

// i18n: chat, why a message to an agent on an organization computer was not sent
fn sign_in() -> String {
    clarp_core::tr!("Sign in to the organization to send messages.")
}

#[derive(Default)]
pub(super) struct Edge {
    /// What this run knows of each organization's session, without the refresh
    /// token. `None` is one that ended: the store may still have it.
    sessions: HashMap<OrgKey, Option<OrgConnection>>,
    last: Option<(String, Instant)>,
    peer_keyring: bool,
    pub(super) pending: HashSet<String>,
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
    org: OrgKey,
    member: String,
    device: String,
    host: String,
}

struct Route {
    host: String,
    connection: OrgConnection,
    store: Option<Backend>,
}

impl Route {
    fn scope(&self) -> Scope {
        Scope {
            org: self.connection.key(),
            member: self.connection.user_id.clone(),
            device: self.connection.device_id.clone(),
            host: self.host.clone(),
        }
    }

    async fn client(&mut self) -> Result<OrgHttpClient, String> {
        if !self.connection.has_session()
            && let Some(store) = &self.store
        {
            org_credentials::load(store, &mut self.connection).await;
        }
        if !self.connection.has_session() {
            return Err(sign_in());
        }
        Ok(OrgHttpClient::from_connection(&self.connection))
    }
}

fn key(base: &str) -> String {
    format!("managedEdge/{base}")
}

impl Engine {
    /// The access its managed computers are reached with. Every organization
    /// has its own, whichever is on screen.
    pub fn set_edge_session(&mut self, connection: &OrgConnection) {
        let session = OrgConnection {
            refresh_token: String::new(),
            scim_token: String::new(),
            ..connection.clone()
        };
        self.note_edge_session(connection.key(), Some(session));
    }

    /// The member signed out of this organization.
    pub fn end_edge_session(&mut self, connection: &OrgConnection) {
        self.note_edge_session(connection.key(), None);
    }

    fn note_edge_session(&mut self, org: OrgKey, session: Option<OrgConnection>) {
        self.edge.sessions.insert(org, session);
        for peer in &mut self.peers.list {
            // Peer engines have a snapshot of settings. A sign-out must
            // invalidate it even while the OS keyring deletion is pending.
            peer.engine.edge.sessions.clone_from(&self.edge.sessions);
        }
    }

    pub(super) fn inherit_edge(&mut self, primary: &Engine) {
        self.edge.sessions.clone_from(&primary.edge.sessions);
        self.edge.peer_keyring = primary.keyring;
    }

    pub fn bind_workspace(&mut self, assignment: &ProvisionedManagedHost, org: &OrgConnection) {
        let setting = key(&normalized_base_url(&assignment.host_url));
        if !assignment.host_mode.is_managed()
            || !assignment.intent_buffered_wake
            || assignment.host_id.is_empty()
            || !org.is_member()
        {
            self.settings.remove(&setting);
            return;
        }
        self.set_edge_session(org);
        self.settings.set(
            &setting,
            json!({
                "host":assignment.host_id, "origin":org.effective_base_url(), "org":org.org_id, "member":org.user_id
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

    /// The membership the connected computer was assigned through.
    fn assigned_by(&self) -> Option<OrgConnection> {
        let binding = self.settings.get(&key(&self.base_url))?;
        let field = |name: &str| binding[name].as_str().unwrap_or_default();
        // A binding from an older version does not name the organization.
        OrgConnections::load(&self.settings).member_at(field("origin"), field("member"), field("org")).cloned()
    }

    /// Which memberships the connected computer may be told of. One that an
    /// organization manages reads what this app reports, and the member's
    /// other organizations are none of its business.
    pub fn may_tell_of(&self) -> impl Fn(&OrgConnection) -> bool + use<> {
        let managed = self.is_managed_host() || self.saved_hosts().iter().any(|h| h.url == self.base_url && h.is_managed());
        let only = managed.then(|| self.assigned_by());
        move |org| only.as_ref().is_none_or(|only| only.as_ref().is_some_and(|only| only.same_account(org)))
    }

    fn edge_route(&self) -> Option<Route> {
        let binding = self.settings.get(&key(&self.base_url))?;
        let mut connection = self.assigned_by()?;
        match self.edge.sessions.get(&connection.key()) {
            Some(Some(current)) if current.same_account(&connection) => {
                connection.access_token.clone_from(&current.access_token);
            }
            Some(_) => return None,
            None => {}
        }
        Some(Route {
            host: binding["host"].as_str()?.to_owned(),
            connection,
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
    use clarp_core::org_client::{
        ORG_BASE_URL_KEY, ORG_ID_KEY, ORG_USER_ID_KEY, OrgAuthSession, OrgUserProfile,
    };
    use clarp_core::settings::Settings;

    fn engine(base: &str, settings: Settings) -> Engine {
        let config = Config {
            base_url: base.into(),
            token: String::new(),
            settings,
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: None,
        };
        Engine::new(config, || {}).unwrap()
    }

    fn session(user: &str) -> OrgAuthSession {
        OrgAuthSession {
            user: OrgUserProfile { id: user.into(), ..Default::default() },
            access_token: format!("access-{user}"),
            ..Default::default()
        }
    }

    fn assignment(base: &str) -> ProvisionedManagedHost {
        ProvisionedManagedHost {
            host_id: "unique".into(),
            host_url: base.into(),
            intent_buffered_wake: true,
            host_mode: clarp_core::host_mode::HostMode::Managed,
            ..Default::default()
        }
    }

    #[test]
    fn a_computer_one_organization_manages_is_told_of_no_other() {
        let base = "https://assigned.example.test";
        let mut settings = Settings::in_memory();
        let mut orgs = OrgConnections::default();
        orgs.sign_in("https://alpha.example.test", "org-alpha", "Alpha", &session("alice"), &mut settings);
        orgs.sign_in("https://beta.example.test", "org-beta", "Beta", &session("bob"), &mut settings);
        let mut engine = engine(base, settings);
        let told = |engine: &Engine| {
            let may = engine.may_tell_of();
            orgs.all().filter(|org| may(org)).map(|org| org.org_id.clone()).collect::<Vec<_>>()
        };
        assert_eq!(told(&engine), ["org-alpha", "org-beta"], "the member's own computer");
        clarp_core::hosts::remember_with_mode(&mut engine.settings, base, "Work", "managed", "Alpha");
        assert!(told(&engine).is_empty(), "which organization manages it is not known");
        let alpha = orgs.all().next().unwrap();
        engine.bind_workspace(&assignment(base), alpha);
        assert_eq!(told(&engine), ["org-alpha"]);
    }

    /// Settings from before there could be several organizations: one key per
    /// field, and a computer that was bound without its organization's ID.
    #[test]
    fn a_computer_bound_by_an_older_version_finds_its_member() {
        let base = "https://assigned.example.test";
        let mut settings = Settings::in_memory();
        for (key, value) in [
            (ORG_BASE_URL_KEY, "https://org.example.test"),
            (ORG_ID_KEY, "org-alpha"),
            (ORG_USER_ID_KEY, "alice"),
        ] {
            settings.set(key, value);
        }
        clarp_core::hosts::remember_with_mode(&mut settings, base, "Work", "managed", "Org");
        let binding = json!({"host": "unique", "origin": "https://org.example.test", "member": "alice"});
        settings.set(&key(base), binding);
        let mut engine = engine(base, settings);
        assert!(engine.edge_route().is_some());

        // Joining another organization afterwards does not take it away.
        let mut orgs = OrgConnections::load(&engine.settings);
        orgs.sign_in("https://beta.example.test", "org-beta", "Beta", &session("bob"), &mut engine.settings);
        engine.set_edge_session(&orgs.active);
        let route = engine.edge_route().unwrap();
        assert_eq!(route.connection.user_id, "alice");
        assert!(!route.connection.has_session(), "one organization's access never serves another");
    }

    #[test]
    fn progress_is_scoped_to_the_assigned_account_host_and_current_send() {
        let base = "https://assigned.example.test";
        let mut cfg = OrgConnection {
            base_url: "https://org.example.test".into(),
            user_id: "member".into(),
            device_id: "device".into(),
            access_token: "secret".into(),
            ..Default::default()
        };
        let mut settings = Settings::in_memory();
        OrgConnections::from(cfg.clone()).save(&mut settings);
        clarp_core::hosts::remember_with_mode(&mut settings, base, "Work", "managed", "Org");
        let mut engine = engine(base, settings);
        assert!(!engine.edge_configured());
        engine.bind_workspace(&assignment(base), &cfg);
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
        OrgConnections::from(cfg).save(&mut engine.settings);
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
