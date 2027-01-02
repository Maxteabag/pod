//! Shared Settings and Organization connector rows. Each surface owns its
//! authenticated client, browser listener and model independently.
use crate::{App, AppWindow, OrgBridge, ProviderConnectorRow, SettingRow};
use clarp_core::org_client::Act;
use clarp_core::tr;
use clarp_net::by_agent;
use clarp_net::connectors::{Client, Failure, List};
use clarp_presenter::settings_layout::SettingScope;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{cell::RefCell, sync::Arc};
use tokio::task::JoinHandle;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Host,
    Org,
}

thread_local! {
    static HOST: RefCell<Panel> = RefCell::default();
    static ORG: RefCell<Panel> = RefCell::default();
}

#[derive(Default)]
struct Panel {
    client: Option<Arc<Client>>,
    list: List,
    revision: Uuid,
    task: Option<JoinHandle<()>>,
    /// The connector whose sign-in is open in the browser.
    connecting: Option<String>,
    /// The list was read at least once.
    loaded: bool,
    error: Option<Failure>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

enum Action {
    Refresh,
    Connect(String),
    Disconnect(String),
    Policy(String, bool),
}

// The ordinary link opener can copy links to the clipboard or log errors
// containing the whole URL. Sign-in links must go only to the system browser.
async fn browser(address: &str) -> Result<(), Failure> {
    let target = address.to_owned();
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("connector-browser".into())
        .spawn(move || {
            let _ = tx.send(crate::platform::opener::open_browser_silent(&target));
        })
        .map_err(|_| Failure::Browser)?;
    if rx.await.unwrap_or(false) {
        Ok(())
    } else {
        Err(Failure::Browser)
    }
}

impl Scope {
    fn panel(self) -> &'static std::thread::LocalKey<RefCell<Panel>> {
        match self {
            Self::Host => &HOST,
            Self::Org => &ORG,
        }
    }

    fn show(self, app: &App, window: &AppWindow) {
        match self {
            Self::Host => {
                crate::settings_view::show(app, window);
                crate::provider_view::show(app, window);
            }
            Self::Org => {
                let rows = ORG.with_borrow(|p| p.rows(self));
                window
                    .global::<OrgBridge>()
                    .set_connector_rows(ModelRc::new(VecModel::from(rows)));
                if ORG.with_borrow(|p| p.task.is_none()) {
                    crate::org_view::refresh_connector_warnings(window);
                }
            }
        }
    }

    fn run(self, app: &App, action: Action) {
        self.panel().with_borrow_mut(|p| {
            if p.task.is_some() {
                return;
            }
            let Some(client) = p.client.clone().filter(|c| c.current()) else {
                return;
            };
            let revision = Uuid::new_v4();
            p.revision = revision;
            p.error = None;
            p.connecting = match &action {
                Action::Connect(id) => Some(id.clone()),
                _ => None,
            };
            let agent = by_agent::acts();
            p.task = Some(app.engine.borrow().runtime().spawn(async move {
                let result = by_agent::acting_through(agent, async {
                    match action {
                        Action::Refresh => Ok(()),
                        Action::Connect(id) => client.connect(&id, browser).await,
                        Action::Disconnect(id) => client.disconnect(&id).await,
                        Action::Policy(id, required) => client.policy(&id, required).await,
                    }
                })
                .await;
                // Always read the authoritative policy and status again, even
                // when a failed request could have reached the server.
                let list = client.list().await;
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(app) = crate::app() else { return };
                    let Some(window) = crate::window() else {
                        return;
                    };
                    self.panel().with_borrow_mut(|p| {
                        if revision != p.revision || !client.current() {
                            return;
                        }
                        p.task = None;
                        p.connecting = None;
                        p.error = result.err().or_else(|| list.as_ref().err().copied());
                        p.loaded |= list.is_ok();
                        p.list = list.unwrap_or_default();
                    });
                    self.show(&app, &window);
                });
            }));
        });
    }

    fn activate(self, app: &App, window: &AppWindow, key: &str) {
        let action = self.panel().with_borrow_mut(|p| p.action(key));
        if let Some(action) = action {
            self.run(app, action);
            self.show(app, window);
        }
    }
}

impl Panel {
    /// What is done next goes this way: who acts can be somebody else than
    /// who had the list read. True where the rows are of another session.
    fn select(&mut self, client: Client) -> bool {
        let same = self
            .client
            .as_ref()
            .is_some_and(|old| old.same_session(&client));
        if !same {
            *self = Self::default();
        }
        self.client = Some(Arc::new(client));
        !same
    }

    fn key(&self, action: &str) -> String {
        format!("connector:{}:{action}", self.revision)
    }

    fn action(&mut self, key: &str) -> Option<Action> {
        let action = key.strip_prefix(&self.key(""))?;
        if self.connecting.is_some() && action == "cancel" {
            self.task.take()?.abort();
            self.connecting = None;
            return Some(Action::Refresh);
        }
        if self.task.is_some() {
            return None;
        }
        if action == "refresh" {
            return Some(Action::Refresh);
        }
        let (verb, index) = action.split_once(':')?;
        let item = self.list.connectors.get(index.parse::<usize>().ok()?)?;
        let id = item.id.clone();
        match verb {
            "connect" if !item.connected => Some(Action::Connect(id)),
            "disconnect" if item.connected => Some(Action::Disconnect(id)),
            "policy" if self.list.can_manage => {
                Some(Action::Policy(id, !item.require_approval_for_writes))
            }
            _ => None,
        }
    }

    fn rows(&self, scope: Scope) -> Vec<SettingRow> {
        if self.client.is_none() {
            return vec![];
        }
        self.display_rows(scope, self.task.is_some())
    }

    /// Why the last request failed. No raw network errors are displayed.
    fn problem(&self) -> String {
        match self.error {
            // i18n: Connectors, the list could not be read or changed.
            Some(Failure::Request) => tr!("The connectors didn’t answer. Try again."),
            // i18n: Connectors, loopback or system browser could not start.
            Some(Failure::Browser) => tr!("Could not start browser sign-in."),
            // i18n: Connectors, sign-in refused in browser.
            Some(Failure::Denied) => tr!("Sign-in was declined."),
            // i18n: Connectors, no matching callback before the deadline.
            Some(Failure::Timeout) => tr!("Sign-in timed out. Try again."),
            None => String::new(),
        }
    }

    /// The heading comes first, with Refresh, a problem or what is loading.
    /// Each connector follows with one status, one button and its switch.
    fn display_rows(&self, scope: Scope, busy: bool) -> Vec<SettingRow> {
        let row = |kind: &str, key: &str, label: String, detail: String, description: String| {
            SettingRow {
                kind: kind.into(),
                id: self.key(key).into(),
                label: label.into(),
                detail: detail.into(),
                essential: !description.is_empty(),
                description: description.into(),
                scope: SettingScope::Host.wire().into(),
                ..Default::default()
            }
        };
        // i18n: Settings and Organization, heading for accounts agents can use, connected with browser sign-in.
        let title = tr!("Connectors");
        let mut head = if busy && self.connecting.is_none() {
            // i18n: Connectors, progress while retrieving or changing them.
            row("info", "", title, tr!("Loading…"), String::new())
        } else {
            let empty = if self.loaded && self.error.is_none() && self.list.connectors.is_empty() {
                // i18n: Connectors, empty list.
                tr!("No connectors yet.")
            } else {
                String::new()
            };
            // i18n: Connectors, button to reload the list.
            row("action", "refresh", title, tr!("Refresh"), empty)
        };
        head.warning = self.problem().into();
        // The page then offers Try again in place of Refresh.
        head.on = head.kind == "action" && self.error == Some(Failure::Request);
        let mut rows = vec![head];
        for (i, item) in self.list.connectors.iter().enumerate() {
            let waiting = self.connecting.as_ref() == Some(&item.id);
            let (key, button, status) = if waiting {
                // i18n: Connectors, button to stop waiting for the browser, and the status beside it.
                (
                    "cancel".to_owned(),
                    tr!("Cancel"),
                    tr!("Finish signing in using your browser."),
                )
            } else if item.connected {
                // i18n: Connectors, disconnect button and current connected status.
                (
                    format!("disconnect:{i}"),
                    tr!("Disconnect"),
                    tr!("Connected"),
                )
            } else {
                // i18n: Connectors, connect button and current disconnected status.
                (format!("connect:{i}"), tr!("Connect"), tr!("Not connected"))
            };
            let mut service = row("action", &key, item.name.clone(), button, status);
            if scope == Scope::Org {
                service.key = format!("connectors.{}.https", item.id).into();
            }
            rows.push(service);
            let label = if scope == Scope::Org {
                // i18n: Connectors, switch under one connector: its agents ask before they write to it
                tr!("Ask before changing data")
            } else {
                // i18n: Settings, connector switch, found by search too. {} is the connector name.
                tr!("Ask before changing data in {}", item.name)
            };
            let enabled = item.require_approval_for_writes;
            let detail = if scope == Scope::Host && self.list.can_manage {
                String::new()
            } else if enabled {
                // i18n: Connectors, write approval is enabled.
                tr!("On")
            } else {
                // i18n: Connectors, write approval is disabled.
                tr!("Off")
            };
            let kind = if self.list.can_manage {
                "toggle"
            } else {
                "info"
            };
            let mut policy = row(kind, &format!("policy:{i}"), label, detail, String::new());
            if scope == Scope::Org {
                policy.key = format!("connectors.{}.require_approval_for_writes", item.id).into();
            }
            policy.on = enabled;
            rows.push(policy);
        }
        rows
    }
}

#[cfg(feature = "e2e")]
pub(crate) fn gallery_rows(
    list: List,
    error: Option<Failure>,
    connecting: Option<String>,
    busy: bool,
) -> Vec<SettingRow> {
    Panel {
        client: None,
        list,
        revision: Uuid::nil(),
        task: None,
        connecting,
        loaded: true,
        error,
    }
    .display_rows(Scope::Org, busy)
}

pub fn host_rows(app: &App) -> Vec<SettingRow> {
    HOST.with_borrow(|p| {
        if p.client.as_ref().is_some_and(|c| c.current())
            && app.engine.borrow().host_mode_info().oauth_connectors
        {
            p.rows(Scope::Host)
        } else {
            vec![]
        }
    })
}

pub fn sync_host(app: &App, refresh: bool) {
    let client = app.engine.borrow().connector_client();
    let load = HOST.with_borrow_mut(|p| {
        let Some(client) = client else {
            *p = Panel::default();
            return false;
        };
        p.select(client) || refresh
    });
    if load {
        Scope::Host.run(app, Action::Refresh);
    }
}

pub fn host_action(app: &App, window: &AppWindow, key: &str) {
    sync_host(app, false);
    Scope::Host.activate(app, window, key);
}

/// Busy, whether the notice is a problem, the notice and the connectors.
pub fn host_provider_connectors(app: &App) -> (bool, bool, String, Vec<ProviderConnectorRow>) {
    HOST.with_borrow(|p| {
        if !p.client.as_ref().is_some_and(|c| c.current())
            || !app.engine.borrow().host_mode_info().oauth_connectors
        {
            // i18n: connectors page, shown when no service has been added
            return (false, false, tr!("No connectors yet."), Vec::new());
        }
        let busy = p.task.is_some();
        let problem = p.problem();
        let notice = if !problem.is_empty() {
            problem
        } else if p.connecting.is_some() {
            tr!("Finish signing in using your browser.")
        } else if busy && !p.loaded {
            tr!("Loading…")
        } else if p.loaded && p.list.connectors.is_empty() {
            // i18n: connectors page, shown when no service has been added
            tr!("No connectors yet.")
        } else {
            String::new()
        };
        let rows = p
            .list
            .connectors
            .iter()
            .map(|item| ProviderConnectorRow {
                id: item.id.as_str().into(),
                name: item.name.as_str().into(),
                url: item.url.as_str().into(),
                connected: item.connected,
                status_label: if item.connected {
                    tr!("Connected")
                } else {
                    tr!("Not connected")
                }
                .into(),
                require_write_approval: item.require_approval_for_writes,
                can_manage: p.list.can_manage,
            })
            .collect();
        (busy, p.error.is_some(), notice, rows)
    })
}

pub fn host_connect_by_id(app: &App, window: &AppWindow, id: &str) {
    sync_host(app, false);
    Scope::Host.run(app, Action::Connect(id.to_owned()));
    Scope::Host.show(app, window);
}

pub fn host_disconnect_by_id(app: &App, window: &AppWindow, id: &str) {
    sync_host(app, false);
    Scope::Host.run(app, Action::Disconnect(id.to_owned()));
    Scope::Host.show(app, window);
}

pub fn host_toggle_policy_by_id(app: &App, window: &AppWindow, id: &str) {
    sync_host(app, false);
    let next = HOST.with_borrow(|p| {
        p.list
            .connectors
            .iter()
            .find(|c| c.id == id)
            .map(|c| !c.require_approval_for_writes)
    });
    if let Some(required) = next {
        Scope::Host.run(app, Action::Policy(id.to_owned(), required));
        Scope::Host.show(app, window);
    }
}

pub fn reset_host() {
    HOST.set(Panel::default());
}

pub fn reset_org(window: &AppWindow) {
    ORG.set(Panel::default());
    window
        .global::<OrgBridge>()
        .set_connector_rows(Default::default());
}

pub fn refresh_org(window: &AppWindow) {
    let Some(app) = crate::app() else { return };
    let Some(client) = crate::org_view::connector_client() else {
        reset_org(window);
        return;
    };
    ORG.with_borrow_mut(|p| p.select(client));
    Scope::Org.run(&app, Action::Refresh);
    Scope::Org.show(&app, window);
}

pub fn org_action(key: &str) {
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
        return;
    };
    if window.get_surface() != "organization"
        || window.global::<OrgBridge>().get_active_tab() != "connectors"
    {
        return;
    }
    // To look again, and to wait no longer, changes nothing there.
    let changes = ![":refresh", ":cancel"].iter().any(|end| key.ends_with(end));
    if changes && !crate::org_view::may(Act::Decide) {
        return;
    }
    let Some(client) = crate::org_view::connector_client() else {
        reset_org(&window);
        return;
    };
    if ORG.with_borrow_mut(|p| p.select(client)) {
        refresh_org(&window);
    } else {
        Scope::Org.activate(&app, &window, key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_net::connectors::Connector;

    #[test]
    fn connectors_show_loading_problems_and_the_open_sign_in_where_they_belong() {
        let mut panel = Panel::default();
        assert_eq!(panel.display_rows(Scope::Org, true)[0].kind, "info");
        // Nothing was read yet, so the list is not called empty.
        assert!(
            panel.display_rows(Scope::Org, false)[0]
                .description
                .is_empty()
        );
        panel.loaded = true;
        assert_eq!(
            panel.display_rows(Scope::Org, false)[0].description,
            "No connectors yet."
        );
        panel.error = Some(Failure::Denied);
        let head = panel.display_rows(Scope::Org, false).remove(0);
        assert_eq!(
            (head.warning.as_str(), head.description.as_str()),
            ("Sign-in was declined.", "")
        );
        panel.error = None;
        panel.list.connectors.push(Connector {
            id: "a".into(),
            name: "Notes".into(),
            url: "https://mcp.test".into(),
            connected: false,
            scopes: vec![],
            expires_at: None,
            require_approval_for_writes: true,
        });
        panel.connecting = Some("a".into());
        let rows = panel.display_rows(Scope::Org, true);
        assert_eq!(rows[1].detail, "Cancel");
        assert!(rows[1].id.ends_with(":cancel"));
    }

    #[test]
    fn connectors_rows_respect_policy_and_reject_stale_or_mismatched_actions() {
        let client = clarp_net::org::OrgHttpClient::new("https://org.test", "fixture")
            .connectors()
            .unwrap();
        let mut panel = Panel::default();
        assert!(panel.select(client));
        panel.list.connectors.push(Connector {
            id: "a".into(),
            name: "Notes".into(),
            url: "https://name:pass@mcp.test/tools?private=1#fragment".into(),
            connected: false,
            scopes: vec!["read".into()],
            expires_at: Some(1234567890),
            require_approval_for_writes: true,
        });
        for scope in [Scope::Host, Scope::Org] {
            let rows = panel.rows(scope);
            assert_eq!(rows.len(), 3);
            if scope == Scope::Org {
                assert_eq!(rows[1].key, "connectors.a.https");
                assert_eq!(rows[2].key, "connectors.a.require_approval_for_writes");
            } else {
                assert!(rows[1].key.is_empty() && rows[2].key.is_empty());
            }
            assert_eq!(rows[2].kind, "info");
            // The name, one status and one button. No address or access scope.
            assert_eq!(
                (rows[1].label.as_str(), rows[1].description.as_str()),
                ("Notes", "Not connected")
            );
            assert!(panel.action(&rows[2].id).is_none());
            assert!(matches!(panel.action(&rows[1].id), Some(Action::Connect(id)) if id=="a"));
            panel.list.can_manage = true;
            panel.list.connectors[0].connected = true;
            assert!(panel.action(&rows[1].id).is_none());
            let rows = panel.rows(scope);
            assert_eq!(rows[2].kind, "toggle");
            assert!(rows[2].on);
            assert!(matches!(
                panel.action(&rows[2].id),
                Some(Action::Policy(_, false))
            ));
            assert!(matches!(
                panel.action(&rows[1].id),
                Some(Action::Disconnect(_))
            ));
            panel.revision = Uuid::new_v4();
            assert!(panel.action(&rows[2].id).is_none());
            panel.list.can_manage = false;
            panel.list.connectors[0].connected = false;
        }
    }
}
