//! "Add Managed Host" flow (Organization surface & Connection/Host dialog):
//! 1. Normalizes org domain/URL and fetches `GET /.well-known/pod-org.json`
//! 2. Uses existing Org session OR launches OIDC/PKCE loopback sign-in
//! 3. Calls `POST /v1/me/host` to provision the user's assigned Managed Host
//! 4. Connects Desktop to the provisioned Host with `host_mode = "managed"`

use crate::control::bindings::*;
use std::net::TcpListener;
use std::rc::Rc;
use std::time::Duration;

use clarp_core::org_client::{
    self, Act, OrgConnection, OrgDevice, OrgDiscovery, OrgFailure, ProvisionedManagedHost, normalize_org_domain_or_url, pkce_s256_challenge,
};
use clarp_net::org::OrgHttpClient;
use clarp_presenter::people;
use slint::{ComponentHandle, SharedString};

use crate::{App, AppWindow, ConnectionBridge, OrgBridge, OrgGovBridge, pump_now};

use super::auth::save_auth_session;
use super::{STATE, account, know_connections, renewal, set_error, set_status, show_tab};

fn set_managed_busy(window: &AppWindow, busy: bool) {
    window.global::<OrgGovBridge>().set_managed_host_busy(busy);
}

/// Says under the address how it stands. Nothing is under way any more, and
/// nothing is offered.
pub(super) fn note(window: &AppWindow, text: &str) {
    let gov = window.global::<OrgGovBridge>();
    gov.set_managed_host_busy(false);
    gov.set_managed_host_status(text.into());
    gov.set_managed_host_fresh(false);
}

fn set_managed_status(window: &AppWindow, msg: impl Into<String>) {
    let text = msg.into();
    note(window, &text);
    set_status(window, text);
}

fn set_managed_error(window: &AppWindow, msg: impl Into<String>) {
    let text = msg.into();
    note(window, &text);
    if *crate::app().map(|a| a.overlay.borrow().clone()).unwrap_or_default() == *"connection" {
        window.global::<ConnectionBridge>().set_dialog_error(text.clone().into());
    }
    set_error(window, text);
}

fn apply_discovery(window: &AppWindow, disc: &OrgDiscovery) {
    let gov = window.global::<OrgGovBridge>();
    gov.set_discovered_org_name(disc.org_name.clone().into());
    gov.set_discovered_managed_mode(disc.managed_mode);
    gov.set_discovered_oidc_enabled(disc.oidc_enabled);
    let profiles_summary = if disc.routing_profiles.is_empty() {
        String::new()
    } else {
        let labels: Vec<&str> = disc.routing_profiles.iter().map(|p| p.label.as_str()).collect();
        // i18n: Organization, the ways the organization sends work to AI models; the value is their names
        clarp_core::tr!("Routing profiles: {}", labels.join(clarp_core::text::list_comma()))
    };
    gov.set_discovered_profiles_summary(profiles_summary.into());
}

fn none_assigned(window: &AppWindow) {
    // i18n: Organization, the organization has not assigned a computer
    set_managed_error(window, clarp_core::tr!("Ask your organization to check which computer is assigned to you."));
}

/// Brings the page of that organization to the front, where the button asks
/// for the member's computer. False for somebody who went on to something
/// else: they hear how it stands when they ask again.
fn shows_its_page(app: &Rc<App>, window: &AppWindow, org: &OrgConnection) -> bool {
    let asked_in_dialog = app.overlay.borrow().as_str() == "connection";
    let on_page = window.get_surface() == "organization";
    let in_front = STATE.with_borrow(|st| st.orgs.active.key() == org.key());
    if asked_in_dialog {
        crate::commands::close_overlay(app, window);
    }
    if asked_in_dialog || (on_page && !in_front) {
        account::visit(app, window, Some(&org.key()), account::Page::SignIn);
    } else if !in_front {
        return false;
    } else if on_page && window.global::<OrgBridge>().get_active_tab() == "connect" {
        // There the button is only for somebody who is not signed in yet.
        show_tab(window, "setup");
    }
    true
}

/// This device has to be let in first. It says what helps beside the button
/// that asks again. Somebody who has no other device to do that on can go on
/// from there.
fn must_wait(app: &Rc<App>, window: &AppWindow, org: &OrgConnection, refusal: &OrgFailure, devices: &[OrgDevice]) {
    if !shows_its_page(app, window, org) {
        return note(window, "");
    }
    let alone = people::starts_fresh(devices);
    note(window, &if alone { people::waiting(devices) } else { refusal.sentence() });
    window.global::<OrgGovBridge>().set_managed_host_fresh(alone);
}

fn connect_provisioned_host(app: &Rc<App>, window: &AppWindow, prov: ProvisionedManagedHost, org: &OrgConnection) {
    if prov.host_url.trim().is_empty() {
        return none_assigned(window);
    }
    let display_name = if prov.host_name.trim().is_empty() {
        prov.org_name.clone()
    } else {
        prov.host_name.clone()
    };
    app.engine.borrow_mut().bind_workspace(&prov, org);
    app.engine.borrow_mut().connect_managed_host(
        &prov.host_url,
        &prov.session_token,
        &display_name,
        &prov.org_name,
    );
    pump_now(app);
    crate::commands::close_overlay(app, window);
    if window.get_surface() == "organization" {
        window.set_surface("chats".into());
        super::clear_if_hidden(window);
    }
    set_managed_status(
        window,
        // i18n: Organization, starting the connection after selecting a work computer
        clarp_core::tr!("Connecting to {}…", display_name),
    );
}

thread_local! {
    /// The step under way: the address looked up, the browser waited for, or
    /// a computer being assigned.
    static STEP: std::cell::RefCell<Option<(uuid::Uuid, tokio::task::JoinHandle<()>)>> =
        const { std::cell::RefCell::new(None) };
}

fn under_way(id: uuid::Uuid) -> bool {
    STEP.with_borrow(|step| step.as_ref().is_some_and(|(current, _)| *current == id))
}

/// Ends the step under way: its request is dropped, and a browser that
/// answers later finds nobody listening.
pub(super) fn cancel_step(window: &AppWindow) {
    if let Some((_, task)) = STEP.take() {
        task.abort();
        note(window, "");
    }
}

/// Makes `work` the step under way. Only that one may complete: a cancelled
/// task may already have queued a result for the UI.
fn begin<T: Send + 'static>(
    window: &AppWindow,
    runtime: &tokio::runtime::Handle,
    id: uuid::Uuid,
    status: String,
    work: impl Future<Output = T> + Send + 'static,
    done: impl FnOnce(&Rc<App>, &AppWindow, T) + Send + 'static,
) {
    cancel_step(window);
    note(window, &status);
    set_managed_busy(window, true);
    let by = crate::control::acting();
    let task = runtime.spawn(async move {
        let result = work.await;
        let _ = slint::invoke_from_event_loop(move || {
            if !under_way(id) {
                return;
            }
            STEP.take();
            if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
                crate::control::acting_for(by, || done(&app, &window, result));
            }
        });
    });
    STEP.set(Some((id, task)));
}

/// Asks the organization for the member's computer, and connects to it.
/// `fresh`: this device first goes on without the older messages, as somebody
/// does who has no other one to let it in on. Both wait for the member's own
/// word (`asks_for_computer`).
fn spawn_provision(app: &App, window: &AppWindow, org: OrgConnection, fresh: bool) {
    let runtime = app.engine.borrow().runtime();
    // i18n: Organization, waiting for a computer to be assigned
    let waiting = clarp_core::tr!("Getting your work computer ready…");
    let client = crate::control::signed(app, &org.key(), renewal::client(&org));
    let work = async move {
        if fresh && let Err(failure) = client.start_fresh().await {
            return Err((failure, Vec::new()));
        }
        match client.provision_my_host().await {
            Err(failure) if failure.is("device_not_approved") => {
                // Which other devices the member has decides what helps.
                let devices = client.my_devices().await.unwrap_or_default();
                Err((failure, devices))
            }
            answer => answer.map_err(|failure| (failure, Vec::new())),
        }
    };
    begin(window, &runtime, uuid::Uuid::new_v4(), waiting, work, move |app, window, assigned| match assigned {
        Ok(prov) => connect_provisioned_host(app, window, prov, &org),
        Err((failure, devices)) if failure.is("device_not_approved") => must_wait(app, window, &org, &failure, &devices),
        Err((failure, _)) if failure.is("managed_host_not_assigned") => none_assigned(window),
        Err((failure, _)) => set_managed_error(window, failure.sentence()),
    });
}

/// A computer that works for the member, and from when on this one reads, are
/// for them to say.
fn asks_for_computer(app: &App, org: &OrgConnection) -> bool {
    crate::control::may_at_their_word(app, &org.key(), Act::Decide)
}

/// The last step of what began with an address. Where an agent began it, the
/// member may only have signed in.
fn ask_for_computer(app: &Rc<App>, window: &AppWindow, org: OrgConnection) {
    if asks_for_computer(app, &org) {
        return spawn_provision(app, window, org, false);
    }
    let here = shows_its_page(app, window, &org);
    // i18n: Organization, beside the button “Connect my computer”: an agent began to connect you, and the last step is yours
    note(window, &if here { clarp_core::tr!("Choose Connect my computer to go on.") } else { String::new() });
}

/// Launches OIDC/PKCE sign-in against `base_url` and, on completion, saves the
/// Org session and automatically calls `POST /v1/me/host` when `provision_after` is true.
pub(super) fn run_oidc_login(window: &AppWindow, base_url: String, provision_after: bool) {
    let Some(app) = crate::app() else { return };
    let runtime = app.engine.borrow().runtime();
    let bound = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr().map(|addr| (addr.port(), l)));
    let (port, listener) = match bound {
        Ok(bound) => bound,
        Err(err) => {
            // i18n: Organization, single sign-on could not start on this computer; the value is the reason
            set_managed_error(window, clarp_core::tr!("Could not start single sign-on: {}", err));
            return;
        }
    };
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let verifier = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let challenge = pkce_s256_challenge(&verifier);
    let client = OrgHttpClient::new(base_url.clone(), "");
    let id = uuid::Uuid::new_v4();
    let work = async move {
        let start = client.oidc_start(&redirect_uri, &challenge, "Pod Desktop").await?;
        let auth_url = start.authorization_url.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if under_way(id) {
                crate::open_link(&auth_url);
            }
        });
        let answer = super::oidc_callback::receive(listener, &start.state);
        let (code, state) = tokio::time::timeout(Duration::from_secs(180), answer)
            .await
            // i18n: Organization, the browser sign-in was not finished in time
            .map_err(|_| clarp_core::tr!("Sign-in timed out. Try again."))??;
        let session = client.oidc_callback(&state, &code, &verifier).await?;
        Ok((client.healthz().await.unwrap_or_default(), session))
    };
    // i18n: Organization, user must finish sign-in in the browser
    let waiting = clarp_core::tr!("Sign in using your browser, then return to Pod.");
    begin(window, &runtime, id, waiting, work, move |app, window, signed_in: Result<_, String>| {
        let (found, session) = match signed_in {
            Ok(signed_in) => signed_in,
            Err(err) => return set_managed_error(window, err),
        };
        // i18n: Organization, confirmation after single sign-on
        let done = clarp_core::tr!("Signed in via Organization SSO.");
        save_auth_session(window, &base_url, &found, &session, &done);
        if provision_after {
            ask_for_computer(app, window, STATE.with_borrow(|st| st.orgs.active.clone()));
        } else {
            set_managed_busy(window, false);
        }
    });
}

/// Runs the complete Add Managed Host flow:
/// `GET /.well-known/pod-org.json` -> existing session or OIDC -> `POST /v1/me/host` -> connect.
pub(super) fn run_discover_and_add(window: &AppWindow, raw_domain: &str) {
    if window.global::<OrgGovBridge>().get_managed_host_busy() {
        return;
    }
    let base_url = normalize_org_domain_or_url(raw_domain);
    if base_url.is_empty() {
        // i18n: Organization, the address field was empty; acme.com is an example
        set_managed_error(window, clarp_core::tr!("Enter your organization domain or URL (e.g. acme.com)."));
        return;
    }
    let Some(app) = crate::app() else { return };
    let runtime = app.engine.borrow().runtime();
    // i18n: Organization, looking up the company address
    let looking = clarp_core::tr!("Finding your organization…");
    let client = OrgHttpClient::new(base_url.clone(), "");
    let work = async move { client.discover_org().await };
    begin(window, &runtime, uuid::Uuid::new_v4(), looking, work, move |app, window, found| {
        let Ok(disc) = found else {
            // i18n: Organization, failed company address lookup
            return set_managed_error(window, clarp_core::tr!("Check the organization’s address and your connection, then try again."));
        };
        apply_discovery(window, &disc);
        let member = STATE.with_borrow(|st| {
            let origin = org_client::canonical_origin(&base_url);
            st.orgs.all().find(|org| org.has_session() && org.key().origin == origin).cloned()
        });
        if let Some(org) = member {
            ask_for_computer(app, window, org);
        } else if disc.oidc_enabled {
            run_oidc_login(window, base_url, true);
        } else {
            if window.get_surface() != "organization" {
                crate::commands::close_overlay(app, window);
                super::open(app, window);
            }
            // A code alone does not say where it leads.
            let bridge = window.global::<OrgBridge>();
            bridge.set_join_address(base_url.into());
            bridge.set_join_form(true);
            set_managed_status(
                window,
                // i18n: Organization, invite sign-in after looking up a company address
                clarp_core::tr!("Found {}. Use your invite to join, then choose Connect my computer.", disc.org_name),
            );
        }
    });
}

/// Entrypoint from the Connection / Host dialog (`ConnectionBridge.add-managed-host`).
pub fn add_managed_host_from_connection(app: &Rc<App>, window: &AppWindow, domain: &str) {
    // An invitation pasted into the company address box is still an
    // invitation. Only show it for review, never redeem it on paste.
    if clarp_core::endpoint::is_pairing_link_scheme(domain) {
        let invite = org_client::parse_org_join_link(domain);
        if app.features.borrow().is_command_allowed("organization")
            && !invite.code.is_empty() && invite.code != domain.trim()
        {
            window.global::<crate::HostDownBridge>().invoke_open_invite();
            window.global::<OrgBridge>().set_join_input(domain.trim().into());
        } else {
            // i18n: Connection dialog, a link was pasted in the company address field
            set_managed_error(window, clarp_core::tr!("Enter your company address or use the pairing field for a computer link."));
        }
        return;
    }
    window.global::<OrgGovBridge>().set_managed_domain(domain.into());
    // Somebody who is signed in there already needs no other sign-in.
    know_connections(app);
    run_discover_and_add(window, domain);
}

pub(super) fn wire(gov: &OrgGovBridge<'_>) {
    gov.bind_discover_and_add_managed_host(|domain| {
        if let Some(window) = crate::window() {
            run_discover_and_add(&window, &domain);
        }
    });

    gov.bind_provision_managed_host(|| {
        crate::with_window(|app, window| {
            let Some((_, _, org)) = super::current_client() else { return };
            if !org.has_session() {
                // i18n: Organization, a computer was asked for before signing in
                set_managed_error(window, clarp_core::tr!("Sign in to your organization first."));
                return;
            }
            if asks_for_computer(app, &org) {
                spawn_provision(app, window, org, false);
            }
        });
    });

    gov.bind_start_fresh(|| {
        crate::with_window(|app, window| {
            let Some((_, _, org)) = super::current_client() else { return };
            // Only where it was offered.
            if asks_for_computer(app, &org) && window.global::<OrgGovBridge>().get_managed_host_fresh() {
                spawn_provision(app, window, org, true);
            }
        });
    });

    gov.bind_cancel_managed_host(|| {
        if let Some(window) = crate::window() {
            cancel_step(&window);
        }
    });

    gov.bind_start_oidc_login(|| {
        let Some(window) = crate::window() else { return };
        let gov = window.global::<OrgGovBridge>();
        let raw = gov.get_managed_domain().to_string();
        let target = if !raw.trim().is_empty() {
            normalize_org_domain_or_url(&raw)
        } else {
            org_client::normalize_org_base_url(&window.global::<OrgBridge>().get_server_url())
        };
        if target.is_empty() {
            // i18n: Organization, single sign-on was started with the address field empty
            set_managed_error(&window, clarp_core::tr!("Enter your organization’s address first."));
            return;
        }
        let _ = SharedString::new();
        run_oidc_login(&window, target, true);
    });
}
