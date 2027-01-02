//! Keeps the sessions in the credential store, one task after the other: a
//! token that was replaced must never be written after the one that replaced it.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use clarp_core::org_client::{OrgConnection, OrgKey};
use clarp_net::{credentials::Backend, org_credentials};
use tokio::{runtime::Handle, sync::oneshot, task::JoinHandle};

use crate::App;

/// How long the app waits for the store when it closes.
const LAST_CHANCE: Duration = Duration::from_secs(2);

thread_local! {
    /// Resolves when the task that was queued last is over.
    static LAST: RefCell<Option<oneshot::Receiver<()>>> = const { RefCell::new(None) };
}

/// Sessions of which the store has an older version, since writing them failed.
static BEHIND: Mutex<BTreeSet<OrgKey>> = Mutex::new(BTreeSet::new());

fn behind<T>(look: impl FnOnce(&mut BTreeSet<OrgKey>) -> T) -> T {
    look(&mut BEHIND.lock().unwrap_or_else(PoisonError::into_inner))
}

/// `None` keeps every session in memory only.
pub(super) fn backend(app: &Rc<App>) -> Option<Backend> {
    let off = std::env::var("CLARP_KEYRING").is_ok_and(|v| v == "off");
    (!off).then(|| Backend::from_settings(app.engine.borrow().settings()))
}

fn queue<T: Send + 'static>(runtime: &Handle, task: impl Future<Output = T> + Send + 'static) -> JoinHandle<T> {
    let (done, last) = oneshot::channel();
    let before = LAST.replace(Some(last));
    runtime.spawn(async move {
        if let Some(before) = before {
            let _ = before.await;
        }
        let result = task.await;
        let _ = done.send(());
        result
    })
}

/// Stores what the connection holds now. Its managed computers use it too.
pub(super) fn keep(app: &Rc<App>, org: &OrgConnection) {
    app.engine.borrow_mut().set_edge_session(org);
    let Some(backend) = backend(app) else { return };
    let (runtime, org) = (app.engine.borrow().runtime(), org.clone());
    queue(&runtime, async move {
        let stored = org_credentials::store(&backend, &org).await;
        if let Err(error) = &stored {
            eprintln!("Organization: a session could not be stored: {error}");
        }
        behind(|keys| if stored.is_ok() { keys.remove(&org.key()) } else { keys.insert(org.key()) });
    });
}

/// Keeps one more secret, and tells whether the store took it. None without
/// a store.
pub(super) fn put(app: &Rc<App>, name: String, secret: String) -> Option<JoinHandle<bool>> {
    let backend = backend(app)?;
    let runtime = app.engine.borrow().runtime();
    Some(queue(&runtime, async move {
        let stored = backend.store(&name, &secret).await;
        if let Err(error) = &stored {
            eprintln!("Organization: a secret could not be stored: {error}");
        }
        stored.is_ok()
    }))
}

/// Forgets a session that ended.
pub(super) fn forget(app: &Rc<App>, org: &OrgConnection) {
    app.engine.borrow_mut().end_edge_session(org);
    let Some(backend) = backend(app) else { return };
    let (runtime, org) = (app.engine.borrow().runtime(), org.clone());
    queue(&runtime, async move {
        org_credentials::remove(&backend, &org).await;
        behind(|keys| keys.remove(&org.key()));
    });
}

/// Forgets a session that its organization has ended, and that would be found
/// again otherwise.
pub(super) fn forget_ended(app: &Rc<App>, org: &OrgConnection) {
    app.engine.borrow_mut().end_edge_session(org);
    let Some(backend) = backend(app) else { return };
    let (runtime, org) = (app.engine.borrow().runtime(), org.clone());
    queue(&runtime, async move { org_credentials::remove_ended(&backend, &org).await });
}

/// Reads the session the store has for a connection. It finds none when what
/// the app holds is newer. Without a store there is nothing to read.
pub(super) fn stored(
    app: &Rc<App>,
    org: &OrgConnection,
) -> Option<impl Future<Output = Option<OrgConnection>> + Send + use<>> {
    let backend = backend(app)?;
    let mut org = OrgConnection {
        access_token: String::new(),
        refresh_token: String::new(),
        scim_token: String::new(),
        ..org.clone()
    };
    let runtime = app.engine.borrow().runtime();
    let read = queue(&runtime, async move {
        let current = !behind(|keys| keys.contains(&org.key()));
        (current && org_credentials::load(&backend, &mut org).await).then_some(org)
    });
    Some(async move { read.await.ok().flatten() })
}

/// Lets the last session be stored before the app exits. A refresh token
/// counts once, so losing a new one would sign the member out.
pub(crate) fn finish(runtime: &Handle) {
    if let Some(last) = LAST.take() {
        let _ = runtime.block_on(async { tokio::time::timeout(LAST_CHANCE, last).await });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn the_store_is_used_in_the_order_things_happened() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
        let order: Arc<Mutex<Vec<usize>>> = Arc::default();
        for n in 0..20 {
            let order = order.clone();
            queue(runtime.handle(), async move {
                // Later tasks are quicker, and would overtake.
                tokio::time::sleep(Duration::from_millis(20 - n as u64)).await;
                order.lock().unwrap().push(n);
            });
        }
        finish(runtime.handle());
        assert_eq!(*order.lock().unwrap(), (0..20).collect::<Vec<_>>());
        finish(runtime.handle());
    }

    #[test]
    fn a_task_that_fails_does_not_stop_the_next() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        queue(runtime.handle(), async { panic!("the store broke") });
        let after = queue(runtime.handle(), async { 7 });
        assert_eq!(runtime.block_on(after).unwrap(), 7);
    }
}
