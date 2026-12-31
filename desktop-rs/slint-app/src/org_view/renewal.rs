//! New access when an organization refuses the old. Access lasts an hour, and
//! the refresh token that gets more of it counts once: spent twice, it ends the
//! session. So everything that is refused at the same time, in the page, in the
//! streams and by the button, waits for one renewal.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use clarp_core::org_client::{OrgConnection, OrgKey, OrgRefreshResult, format_api_error};
use clarp_core::tr;
use clarp_net::org::{OrgAccess, OrgHttpClient};
use slint::ComponentHandle;
use tokio::sync::oneshot;

use super::{STATE, ask_sign_in, console, credentials, live, set_busy, set_error, set_status, show_connection, switcher};
use crate::{AppWindow, OrgBridge};

type Access = Result<String, OrgAccess>;

thread_local! {
    static WAITING: RefCell<HashMap<OrgKey, Vec<oneshot::Sender<Access>>>> = RefCell::default();
}

/// A client for this connection. Its requests and its streams go on with new
/// access when the old has run out.
pub(super) fn client(org: &OrgConnection) -> OrgHttpClient {
    let (key, user) = (org.key(), org.user_id.clone());
    OrgHttpClient::from_connection(org).renewing(Arc::new(move |refused| {
        let (key, user) = (key.clone(), user.clone());
        Box::pin(async move {
            let (answer, access) = oneshot::channel();
            // The app may be closing. Then nobody needs the access any more.
            let _ = slint::invoke_from_event_loop(move || ask(key, &user, &refused, answer));
            access.await.unwrap_or(Err(OrgAccess::Expired))
        })
    }))
}

/// Answers with access that is not `refused`, now or after a renewal.
fn ask(key: OrgKey, user: &str, refused: &str, answer: oneshot::Sender<Access>) {
    let held = STATE.with_borrow(|st| st.orgs.get(&key).filter(|org| org.user_id == user && org.has_session()).cloned());
    let Some(org) = held else {
        let _ = answer.send(Err(OrgAccess::Expired));
        return;
    };
    if org.access_token != refused {
        let _ = answer.send(Ok(org.access_token));
    } else if wait(key, answer) {
        start(org);
    }
}

/// True for the first one that waits: it starts the renewal.
fn wait(key: OrgKey, answer: oneshot::Sender<Access>) -> bool {
    WAITING.with_borrow_mut(|waiting| {
        let answers = waiting.entry(key).or_default();
        answers.push(answer);
        answers.len() == 1
    })
}

fn start(org: OrgConnection) {
    let Some(app) = crate::app() else { return };
    let stored = credentials::stored(&app, &org);
    let runtime = app.engine.borrow().runtime();
    runtime.spawn(async move {
        let stored = match stored {
            Some(read) => read.await,
            None => None,
        };
        let result = renew(&org, stored).await;
        let _ = slint::invoke_from_event_loop(move || renewed(&org, result));
    });
}

/// Another copy of the app may have renewed this session already. What it
/// stored is newer than what is held here, and that has been spent.
async fn renew(org: &OrgConnection, stored: Option<OrgConnection>) -> Result<OrgRefreshResult, OrgAccess> {
    let mut spend = org.refresh_token.clone();
    let newer = stored.filter(|found| !found.refresh_token.is_empty() && found.refresh_token != spend);
    if let Some(found) = newer {
        match OrgHttpClient::from_connection(&found).member().await {
            Ok(member) if member.id == org.user_id => {
                return Ok(OrgRefreshResult { access_token: found.access_token, refresh_token: found.refresh_token });
            }
            // Somebody else is signed in there. This session is its own.
            Ok(_) => {}
            // The other one may be about an older session.
            Err(OrgAccess::Expired | OrgAccess::Removed) => spend = found.refresh_token,
            Err(failed) => return Err(failed),
        }
    }
    if spend.is_empty() {
        return Err(OrgAccess::Expired);
    }
    OrgHttpClient::new(org.effective_base_url(), "").renew(&spend).await
}

fn renewed(org: &OrgConnection, result: Result<OrgRefreshResult, OrgAccess>) {
    let key = org.key();
    let answer = match result {
        Err(OrgAccess::Failed(error)) => Err(OrgAccess::Failed(error)),
        Err(refused) => {
            let ended_here = STATE.with_borrow_mut(|st| {
                let ended_here = st.orgs.expire(&key, &org.refresh_token);
                if ended_here && refused == OrgAccess::Removed {
                    st.removed.insert(key.clone());
                }
                ended_here
            });
            if ended_here {
                ended(&key);
            }
            Err(refused)
        }
        Ok(tokens) => {
            // Somebody may have signed in again, or out, in the meantime. Then
            // the new tokens are not taken, and what is held now counts.
            let (taken, held) = STATE.with_borrow_mut(|st| {
                let taken = st.orgs.renew(&key, &org.refresh_token, tokens);
                (taken, st.orgs.get(&key).filter(|held| held.user_id == org.user_id && held.has_session()).cloned())
            });
            if let (true, Some(held), Some(app)) = (taken, &held, crate::app()) {
                credentials::keep(&app, held);
                refresh_connectors(&key);
            }
            held.map(|held| held.access_token).ok_or(OrgAccess::Expired)
        }
    };
    for waiting in WAITING.with_borrow_mut(|waiting| waiting.remove(&key)).into_iter().flatten() {
        let _ = waiting.send(answer.clone());
    }
}

/// The connectors page holds on to the access it was opened with.
fn refresh_connectors(key: &OrgKey) {
    let Some(window) = crate::window() else { return };
    let shown = window.get_surface() == "organization" && window.global::<OrgBridge>().get_active_tab() == "connectors";
    if shown && STATE.with_borrow(|st| st.orgs.active.key() == *key) {
        crate::connectors::refresh_org(&window);
    }
}

/// There is no more access to be had. The member signs in again.
fn ended(key: &OrgKey) {
    let Some(window) = crate::window() else { return };
    if STATE.with_borrow(|st| st.orgs.active.key() == *key) {
        show_connection(&window);
        ask_sign_in(&window, format_api_error(401, ""));
    } else {
        switcher::sync(&window);
    }
    live::sync(&window);
}

/// The button: renews access now, and says how it went.
pub(super) fn run(window: &AppWindow) {
    let Some(app) = crate::app() else { return };
    let org = STATE.with_borrow(|st| st.orgs.active.clone());
    if org.refresh_token.is_empty() {
        // i18n: Organization, no saved access to renew
        return set_error(window, tr!("Sign in again to renew access."));
    }
    set_busy(window, true);
    let generation = console::epoch();
    let (answer, access) = oneshot::channel();
    ask(org.key(), &org.user_id, &org.access_token, answer);
    let runtime = app.engine.borrow().runtime();
    runtime.spawn(async move {
        let result = access.await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            if generation != console::epoch() {
                return;
            }
            match result {
                Ok(Ok(_)) => {
                    // i18n: Organization, sign-in renewal succeeded
                    set_status(&window, tr!("Access renewed."));
                    super::auth::run_check_health(&window);
                }
                Ok(Err(OrgAccess::Failed(error))) => set_error(&window, error),
                _ => set_busy(&window, false),
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_refused_together_waits_for_one_renewal() {
        let key = OrgKey::new("org-alpha", "https://alpha.example.test");
        let other = OrgKey::new("org-beta", "https://beta.example.test");
        let (first, mut one) = oneshot::channel();
        let (second, mut two) = oneshot::channel();
        let (third, mut three) = oneshot::channel();
        assert!(wait(key.clone(), first));
        assert!(!wait(key.clone(), second), "a refresh token counts once");
        assert!(wait(other.clone(), third), "each organization has its own");
        let org = OrgConnection {
            org_id: "org-alpha".into(),
            base_url: "https://alpha.example.test".into(),
            user_id: "alice".into(),
            ..Default::default()
        };
        renewed(&org, Err(OrgAccess::Failed("away".into())));
        for answer in [&mut one, &mut two] {
            assert_eq!(answer.try_recv().unwrap(), Err(OrgAccess::Failed("away".into())));
        }
        assert!(three.try_recv().is_err(), "org-beta still waits");
        // The next refusal starts a renewal again.
        assert!(wait(key, oneshot::channel().0));
        WAITING.take();
    }

    #[test]
    fn access_that_was_renewed_meanwhile_is_handed_over_at_once() {
        STATE.with_borrow_mut(|st| {
            st.orgs.active = OrgConnection {
                org_id: "org-alpha".into(),
                base_url: "https://alpha.example.test".into(),
                user_id: "alice".into(),
                access_token: "access-new".into(),
                refresh_token: "refresh-new".into(),
                ..Default::default()
            };
        });
        let key = OrgKey::new("org-alpha", "https://alpha.example.test");
        let access = |user: &str| {
            let (answer, mut access) = oneshot::channel();
            ask(key.clone(), user, "access-old", answer);
            access.try_recv().unwrap()
        };
        assert_eq!(access("alice"), Ok("access-new".into()));
        assert_eq!(access("mallory"), Err(OrgAccess::Expired), "never the session of another account");
        assert!(WAITING.with_borrow(HashMap::is_empty));
        STATE.take();
    }
}
