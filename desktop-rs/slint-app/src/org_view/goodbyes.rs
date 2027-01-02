//! An organization hears that the member has signed out here: now, or as soon
//! as it can be reached, also after the next start of the app.

use std::rc::Rc;
use std::time::Duration;

use clarp_core::org_client::{Goodbye, OrgConnection, OrgRefreshResult};
use clarp_engine::people::Remote;
use clarp_net::org_goodbyes::say_goodbye;
use tokio::task::JoinHandle;

use super::credentials;
use crate::App;

/// How long it waits before it tries again the first time.
const FIRST_REST: Duration = Duration::from_secs(5);

/// The session in `left` has just ended here.
pub(super) fn say(app: &Rc<App>, left: &OrgConnection) {
    let Some((mut goodbye, tokens)) = Goodbye::to(left, chrono::Utc::now().timestamp_millis()) else { return };
    if let Some(Remote::Agent(agent, turn)) = crate::control::acting() {
        goodbye.by = Some((agent, turn));
    }
    let kept = credentials::put(app, goodbye.credential(), Goodbye::seal(&tokens));
    if kept.is_some() {
        goodbye.remember(app.engine.borrow_mut().settings_mut());
    }
    tell(app, goodbye, Some(tokens), kept);
}

/// Goes on with those that were not heard before the app was closed.
pub(crate) fn go_on(app: &Rc<App>) {
    let waiting = Goodbye::waiting(app.engine.borrow().settings());
    for goodbye in waiting {
        tell(app, goodbye, None, None);
    }
}

fn tell(app: &Rc<App>, goodbye: Goodbye, tokens: Option<OrgRefreshResult>, kept: Option<JoinHandle<bool>>) {
    let store = credentials::backend(app);
    let runtime = app.engine.borrow().runtime();
    runtime.spawn(async move {
        // What the store did not take is known here only.
        let refused = match kept {
            Some(kept) => !kept.await.unwrap_or(false),
            None => false,
        };
        say_goodbye(&goodbye, tokens, store.as_ref().filter(|_| !refused), FIRST_REST).await;
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(app) = crate::app() {
                goodbye.forget(app.engine.borrow_mut().settings_mut());
            }
        });
    });
}
