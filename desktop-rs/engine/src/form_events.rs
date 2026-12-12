//! HTML form telemetry (iOS 2741+, Host feature `html_form_events`): the
//! loopback page's `window.clarpForm.log(event)` lands in a durable journal
//! per form (`clarp_core::form_events`), and the engine sends it to the Host
//! it was logged against with the app's own credential: batches a second
//! after a burst, retries with backoff, and again after a restart. It never
//! starts a turn or submits answers. A form whose Host follows a draft array
//! (`clarp-agent-artifacts form-events ID --draft-key KEY`) has that array's
//! new entries imported the same way.

mod journal;
mod repair;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, Weak};

use clarp_core::form_events::{Batch, is_permanent, retry_delay};
use clarp_core::json::{self, Object};
use clarp_core::tr;
use serde_json::Value;

use crate::{Engine, Message};
use journal::Journal;

// i18n-screen: form card

// A peer engine can disappear while its page (or a request) still owns
// the store. Never allocate another writer for that directory on re-add.
type Stores = HashMap<(PathBuf, String), Weak<Mutex<FormEvents>>>;
static STORES: LazyLock<Mutex<Stores>> = LazyLock::new(Mutex::default);

fn token() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
struct Delivery {
    in_flight: Option<(u64, Batch)>,
    scheduled: Option<u64>,
    failures: u32,
    stopped: bool,
    config: Option<u64>,
    confirming: bool,
    status: Option<String>,
}

struct Entry {
    journal: Arc<Journal>,
    pages: usize,
    error_shown: bool,
    delivery: Delivery,
}

type Opening = Arc<OnceLock<Result<Arc<Journal>, String>>>;

/// Journals of one recorded origin, shared with the loopback threads.
/// Only the current connection may schedule sends or answer policy requests.
#[derive(Default)]
pub struct FormEvents {
    root: Option<PathBuf>,
    origin: String,
    generation: u64,
    ready: Option<Arc<dyn Fn(String) + Send + Sync>>,
    logs: HashMap<String, Entry>,
    opening: HashMap<String, Opening>,
    locations: HashMap<String, String>,
    // Explicitly verified repairs may drain outstanding queues. Never use
    // their policy or drafts for the replacement address.
    predecessors: Vec<FormEventStore>,
    authority: Option<repair::Authority>,
}

pub type FormEventStore = Arc<Mutex<FormEvents>>;

pub(crate) fn store(root: Option<PathBuf>) -> FormEventStore {
    Arc::new(Mutex::new(FormEvents {
        root,
        ..Default::default()
    }))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn shared(root: PathBuf, origin: &str) -> FormEventStore {
    let mut stores = lock(&STORES);
    stores.retain(|_, owner| owner.strong_count() > 0);
    let weak = stores.entry((root.clone(), origin.to_owned())).or_default();
    if let Some(existing) = weak.upgrade() {
        return existing;
    }
    let owner = store(Some(root));
    lock(&owner).origin = origin.to_owned();
    *weak = Arc::downgrade(&owner);
    owner
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// `CLARP_FORM_EVENTS` (`off` for none), else the user's data dir.
pub(crate) fn default_root() -> Option<PathBuf> {
    match std::env::var("CLARP_FORM_EVENTS") {
        Ok(value) if value == "off" => None,
        Ok(value) if !value.is_empty() => Some(value.into()),
        _ => clarp_core::dirs::data_home().map(|data| data.join("clarp").join("form-events")),
    }
}

impl FormEvents {
    /// Balance each successful page open, including a new open that turns
    /// out to be a cache hit. An outstanding policy may still import the
    /// page's last draft, and a pending batch still needs its sender.
    pub fn release_page(store: &FormEventStore, key: &str) {
        let mut owner = lock(store);
        if let Some(entry) = owner.logs.get_mut(key) {
            entry.pages = entry.pages.saturating_sub(1);
            owner.release_idle(key);
        }
    }

    // Acquire and retire under the same owner lock. A worker, a loopback
    // request or an opener still joining the OnceLock holds another Arc.
    // Each drops it before checking again. The last drop closes the file
    // here, before a concurrent open can try to lock the directory.
    fn release_idle(&mut self, key: &str) {
        if self.logs.get(key).is_some_and(Entry::idle) {
            self.logs.remove(key);
            self.locations
                .retain(|_, location| location.as_str() != key);
        }
    }

    fn finish(store: &FormEventStore, key: &str, journal: Arc<Journal>) {
        let mut owner = lock(store);
        drop(journal);
        owner.release_idle(key);
    }

    // Recheck after sender lookup. Another connection may have taken
    // ownership while this caller waited for the store lock.
    fn delivery_entry(&mut self, key: &str, generation: u64) -> Option<&mut Entry> {
        if generation == 0 || self.generation != generation {
            return None;
        }
        self.logs.get_mut(key)
    }

    // Requests on a retired connection may never answer. Drop their claims
    // on the writer, leaving pages, workers and queued events intact.
    fn reset_delivery(&mut self) {
        self.logs.retain(|_, entry| {
            entry.delivery = Delivery::default();
            !entry.idle()
        });
        self.locations.retain(|_, key| self.logs.contains_key(key));
    }

    fn retire(&mut self, generation: u64) -> Vec<FormEventStore> {
        if self.generation != generation {
            return Vec::new();
        }
        self.generation = 0;
        self.ready = None;
        self.authority = None;
        self.reset_delivery();
        std::mem::take(&mut self.predecessors)
    }

    // Look the current sender up *after* a disk operation. A replacement
    // can have taken over while a scan, import or receipt was in progress.
    fn ready(store: &FormEventStore, key: String) {
        let notify = lock(store).ready.clone();
        if let Some(notify) = notify {
            notify(key);
        }
    }

    // Cold opens and background recovery join the same initialization.
    // Never hold the owner map while parsing or repairing an outbox.
    fn open(
        store: &FormEventStore,
        key: &str,
        form: Option<(&str, &Value)>,
    ) -> Result<Arc<Journal>, String> {
        let (root, origin, opening) = {
            let mut owner = lock(store);
            if let Some(entry) = owner.logs.get_mut(key) {
                return entry.acquire(form);
            }
            let root = owner.root.clone().ok_or("event logging is off")?;
            let opening = owner.opening.entry(key.to_owned()).or_default().clone();
            (root, owner.origin.clone(), opening)
        };
        let result = opening
            .get_or_init(|| Journal::open(&root, &origin, key, form))
            .clone();
        let mut owner = lock(store);
        if owner
            .opening
            .get(key)
            .is_some_and(|current| Arc::ptr_eq(current, &opening))
        {
            owner.opening.remove(key);
        }
        drop(opening);
        let entry = owner.logs.entry(key.to_owned()).or_insert(Entry {
            journal: result?,
            pages: 0,
            error_shown: false,
            delivery: Delivery::default(),
        });
        let opened = entry.acquire(form);
        if opened.is_err() {
            owner.release_idle(key);
        }
        opened
    }

    fn journal(&self, key: &str, origin: &str) -> Result<Arc<Journal>, String> {
        if self.origin != origin {
            return Err("Pending events belong to another Host connection.".into());
        }
        self.logs
            .get(key)
            .map(|e| e.journal.clone())
            .ok_or_else(|| "Reopen the form to resume event logging.".into())
    }

    pub fn log(
        &mut self,
        key: &str,
        event: &Value,
        event_id: &str,
        origin: &str,
    ) -> Result<(), String> {
        self.journal(key, origin)?.log(event, event_id)
    }

    pub fn draft(&mut self, key: &str, values: &Value, origin: &str) -> Result<usize, String> {
        self.journal(key, origin)?.draft(values)
    }

    /// Loopback writes never hold the owner lock across disk operations.
    pub fn log_to(
        store: &FormEventStore,
        key: &str,
        event: &Value,
        event_id: &str,
        origin: &str,
    ) -> Result<(), String> {
        let journal = lock(store).journal(key, origin)?;
        let result = journal.log(event, event_id);
        Self::finish(store, key, journal);
        result
    }

    pub fn draft_to(
        store: &FormEventStore,
        key: &str,
        values: &Value,
        origin: &str,
    ) -> Result<usize, String> {
        let journal = lock(store).journal(key, origin)?;
        let result = journal.draft(values);
        let wake = result.is_err() && journal.pending() > 0;
        Self::finish(store, key, journal);
        if wake {
            // An invalid later element can leave a valid queued prefix.
            Self::ready(store, key.to_owned());
        }
        result
    }
}

impl Engine {
    pub fn form_event_store(&self) -> FormEventStore {
        self.form_events.clone()
    }

    /// An address change and a Host identity change each start a new namespace.
    pub fn form_event_origin(&self) -> String {
        if self.server_id.is_empty() {
            self.base_url.clone()
        } else {
            format!("{}|{}", self.server_id, self.base_url)
        }
    }

    /// The page owns one open until FormEvents::release_page on this store.
    pub fn open_owned_form_events(
        &mut self,
        artifact: &str,
        version: &Value,
    ) -> Result<Option<(FormEventStore, String)>, String> {
        let owner = self
            .form_owner_mut(artifact)
            .ok_or("the form's Host is unavailable")?;
        if !owner.form_events_supported() {
            return Ok(None);
        }
        let key = owner.open_form_events(artifact, version)?;
        Ok(Some((owner.form_event_store(), key)))
    }

    pub fn owned_form_events_changed(&mut self, _artifact: &str, origin: &str, key: &str) {
        self.wake_journal(None, origin, key);
    }

    /// A page may outlive its row or its original peer engine.
    pub fn scoped_form_events_changed(&mut self, store: &FormEventStore, origin: &str, key: &str) {
        self.wake_journal(Some(store), origin, key);
    }

    fn wake_journal(&mut self, store: Option<&FormEventStore>, origin: &str, key: &str) {
        let matches = |engine: &Engine| {
            engine.sender_for(key).is_some_and(|owner| {
                store.is_none_or(|captured| Arc::ptr_eq(captured, &owner))
                    && lock(&owner).origin == origin
            })
        };
        if matches(self) {
            self.form_events_changed(key);
        } else if let Some(peer) = self.peers.list.iter_mut().find(|p| matches(&p.engine)) {
            peer.engine.form_events_changed(key);
        } else {
            eprintln!("Engine: queued form events are waiting for their original Host connection");
        }
    }

    pub fn form_events_supported(&self) -> bool {
        self.form_events_supported
    }

    fn active_journals(&self) -> bool {
        let owner = lock(&self.form_events);
        self.form_events_supported
            && self.form_event_token != 0
            && owner.generation == self.form_event_token
            && owner
                .authority
                .as_ref()
                .is_some_and(|proof| proof.origin == owner.origin && proof.current(self))
    }

    fn sender_for(&self, key: &str) -> Option<FormEventStore> {
        if !self.active_journals() {
            return None;
        }
        let owner = lock(&self.form_events);
        if owner.logs.contains_key(key) {
            return Some(self.form_event_store());
        }
        let predecessors = owner.predecessors.clone();
        drop(owner);
        predecessors.into_iter().find(|store| {
            let source = lock(store);
            source.generation == self.form_event_token && source.logs.contains_key(key)
        })
    }

    /// Returns an opaque key for use with this store. A real open refreshes
    /// the policy, sharing any outstanding lookup for the same form/version.
    /// Call FormEvents::release_page when this page is no longer in use.
    pub fn open_form_events(
        &mut self,
        artifact_id: &str,
        version: &Value,
    ) -> Result<String, String> {
        let form = journal::hash(artifact_id, version);
        let (root, cached) = {
            let owner = lock(&self.form_events);
            (
                owner.root.clone().ok_or("event logging is off")?,
                owner.locations.get(&form).cloned(),
            )
        };
        if !self.active_journals() {
            return Err("the form's Host is unavailable".into());
        }
        let key = match cached {
            Some(ref key) => key.clone(),
            None => journal::location(&root, &self.form_event_origin(), &form)?,
        };
        FormEvents::open(&self.form_events, &key, Some((artifact_id, version)))?;
        if !self.active_journals() {
            FormEvents::release_page(&self.form_events, &key);
            return Err("the form's Host is unavailable".into());
        }
        if cached.is_none() {
            lock(&self.form_events).locations.insert(form, key.clone());
        }
        self.refresh_policy(&key);
        self.form_events_changed(&key);
        Ok(key)
    }

    fn refresh_policy(&self, key: &str) {
        let mut owner = lock(&self.form_events);
        let Some(entry) = owner.delivery_entry(key, self.form_event_token) else {
            return;
        };
        if entry.pages == 0 || entry.delivery.config.is_some() {
            return;
        }
        let request = token();
        entry.delivery.config = Some(request);
        let path = format!(
            "/artifacts/{}/events-config",
            clarp_core::endpoint::percent_encode_segment(&entry.journal.artifact)
        );
        drop(owner);
        self.api.get_with_timeout(
            &format!("form-events-config:{key}:{request}"),
            &path,
            crate::updates::UPDATES_TIMEOUT,
        );
    }

    /// Schedule at most one timer for this journal's queued records.
    pub fn form_events_changed(&mut self, key: &str) {
        let Some(store) = self.sender_for(key) else {
            return;
        };
        let mut owner = lock(&store);
        let Some(entry) = owner.delivery_entry(key, self.form_event_token) else {
            return;
        };
        let send = &mut entry.delivery;
        if send.stopped
            || send.confirming
            || send.in_flight.is_some()
            || send.scheduled.is_some()
            || entry.journal.pending() == 0
        {
            return;
        }
        let token = token();
        send.scheduled = Some(token);
        let delay = retry_delay(send.failures);
        drop(owner);
        self.after(
            delay,
            Message::FormEventsDue {
                key: key.to_owned(),
                token,
            },
        );
    }

    pub(crate) fn form_events_due(&mut self, key: &str, token: u64) {
        let Some(store) = self.sender_for(key) else {
            return;
        };
        let mut owner = lock(&store);
        let Some(entry) = owner.delivery_entry(key, self.form_event_token) else {
            return;
        };
        // Disk completions carry the connection generation. Only a distinct
        // live timer token below may actually dispatch a batch.
        if token == self.form_event_token {
            let update = entry.delivery.status.take().map(|status| {
                (
                    status,
                    entry.journal.artifact.clone(),
                    entry.journal.version.clone(),
                )
            });
            owner.release_idle(key);
            drop(owner);
            if let Some((status, artifact, version)) = update
                && Arc::ptr_eq(&store, &self.form_events)
                && self
                    .form_owner(&artifact)
                    .is_some_and(|owner| Arc::ptr_eq(&owner.form_events, &store))
                && self.owner_ref(&artifact).is_none()
                && self
                    .artifact_row(&artifact)
                    .is_some_and(|row| row["version"] == version)
            {
                self.set_artifact_status(&artifact, &status);
            }
            self.form_events_changed(key);
            return;
        }
        let send = &mut entry.delivery;
        if send.scheduled != Some(token) {
            return;
        }
        send.scheduled = None;
        let batch = match entry.journal.batch() {
            Ok(Some(batch)) => batch,
            Ok(None) => return,
            Err(()) => {
                drop(owner);
                self.form_events_changed(key);
                return;
            }
        };
        let path = format!(
            "/artifacts/{}/events",
            clarp_core::endpoint::percent_encode_segment(&entry.journal.artifact)
        );
        let body = batch.body.clone();
        send.in_flight = Some((token, batch));
        drop(owner);
        self.api
            .post_json(&format!("form-events:{key}:{token}"), &path, body, None);
    }

    pub(crate) fn form_events_server_info(&mut self, info: &Object) {
        self.server_id = json::string(info, "server_id");
        self.form_events_supported = info
            .get("capabilities")
            .and_then(|c| c.get("features"))
            .and_then(Value::as_array)
            .is_some_and(|features| {
                features
                    .iter()
                    .any(|f| f.as_str() == Some("html_form_events"))
            });
        let proof = repair::Authority::new(self, info);
        if self.active_journals()
            && lock(&self.form_events)
                .authority
                .as_ref()
                .is_some_and(|active| {
                    active.identity == proof.identity && active.requested == proof.requested
                })
        {
            return;
        }
        self.retire_form_events();
        // A peer may have to wait for the primary to accept it. Do not
        // overwrite another connection's proof while waiting.
        let mut owner = lock(&self.form_events);
        if owner.generation != 0 {
            let root = owner.root.clone();
            drop(owner);
            self.form_events = store(root);
            lock(&self.form_events).authority = Some(proof);
        } else {
            owner.authority = Some(proof);
            drop(owner);
        }
        if !self.peer && self.repair_identity.is_none() && self.form_events_supported {
            self.attach_journals(&self.form_event_store());
        }
    }

    pub(crate) fn attach_peer_form_events(&mut self, primary: &FormEventStore) {
        if !self.form_events_supported
            || self.server_id.is_empty()
            || self.repair_identity.is_some()
        {
            return;
        }
        self.attach_journals(primary);
    }

    fn attach_journals(&mut self, primary: &FormEventStore) {
        let root = lock(primary).root.clone();
        if self.active_journals() && lock(&self.form_events).root == root {
            return;
        }
        let Some(proof) = lock(&self.form_events)
            .authority
            .clone()
            .filter(|proof| proof.requested.is_none() && proof.current(self))
        else {
            return;
        };
        self.retire_form_events();
        let Some(root) = root else {
            self.form_events = store(None);
            return;
        };
        let generation = token();
        let sources = match repair::sources(&root, &proof) {
            Ok(sources) => sources,
            Err(error) => {
                eprintln!("Engine: cannot cancel the previous form event repair: {error}");
                return;
            }
        };
        let predecessors: Vec<_> = sources
            .iter()
            .map(|old| shared(root.clone(), old))
            .collect();
        self.form_events = shared(root, &proof.origin);
        self.form_event_token = generation;
        self.resume_form_events(&self.form_events, Some(proof), &predecessors);
        for source in predecessors {
            if !self.active_journals() {
                break;
            }
            self.resume_form_events(&source, None, &[]);
        }
    }

    /// Called only when accepting a live repair whose server-info matched
    /// the previously paired identity. A matching id seen on an unrelated
    /// connection is never sufficient to move a queue.
    pub(crate) fn accept_form_event_repair(
        &mut self,
        previous: &Engine,
        primary: &FormEventStore,
    ) -> Result<(), String> {
        let Some(expected) = self.repair_identity.as_deref() else {
            return Ok(());
        };
        let Some(root) = lock(primary).root.clone() else {
            return Ok(());
        };
        let Some(mut proof) = lock(&self.form_events).authority.clone().filter(|proof| {
            proof.requested.as_deref() == Some(expected)
                && proof.current(self)
                && clarp_net::probe::same_host(&proof.identity, expected)
                && (previous.server_id.is_empty() || previous.server_id == expected)
        }) else {
            return Err("The replacement Host could not be verified for form events.".into());
        };
        // A previously unidentified address has no known Host to transfer.
        if !expected.is_empty() {
            let old = format!("{expected}|{}", previous.base_url);
            if old == proof.origin {
                // Pin the old store until the primary attaches us. It keeps
                // its authority and writer until the actual handover.
                let source = shared(root, &old);
                if !Arc::ptr_eq(&source, &self.form_events) {
                    lock(&self.form_events).predecessors.push(source);
                }
            } else {
                if !proof.verifies(&old) || !proof.verifies(&proof.origin) {
                    return Err("The form event repair has an ambiguous Host identity.".into());
                }
                // This must succeed before the caller forgets the old address.
                repair::record(&root, &old, &proof.origin)
                    .map_err(|error| format!("Cannot save the form event repair: {error}"))?;
            }
        }
        proof.requested = None;
        lock(&self.form_events).authority = Some(proof);
        Ok(())
    }

    fn resume_form_events(
        &self,
        store: &FormEventStore,
        proof: Option<repair::Authority>,
        predecessors: &[FormEventStore],
    ) {
        let current = proof.is_some();
        let generation = self.form_event_token;
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let (root, origin, keys) = {
            let mut owner = lock(store);
            let Some(root) = owner.root.clone() else {
                return;
            };
            // Publish the identity, queues and sender as one change. An
            // older attach may have been delayed reading the repair index.
            if owner.generation > generation {
                return;
            }
            owner.authority = proof;
            owner.predecessors = predecessors.to_vec();
            owner.generation = generation;
            owner.ready = Some(Arc::new(move |key| {
                if sender
                    .send(Message::FormEventsDue {
                        key,
                        token: generation,
                    })
                    .is_ok()
                {
                    wake();
                }
            }));
            owner.reset_delivery();
            let keys: Vec<_> = owner
                .logs
                .iter()
                .map(|(key, entry)| (key.clone(), entry.pages != 0))
                .collect();
            (root, owner.origin.clone(), keys)
        };
        for (key, opened) in keys {
            if current && opened {
                self.refresh_policy(&key);
            }
            FormEvents::ready(store, key);
        }
        let store = store.clone();
        let target = (!current).then(|| self.form_event_origin());
        self.runtime.spawn_blocking(move || {
            let mut scan = journal::candidates(&root, &origin);
            for key in scan.keys {
                {
                    let owner = lock(&store);
                    if owner.generation != generation {
                        return;
                    }
                    if owner.logs.contains_key(&key) {
                        continue;
                    }
                }
                match FormEvents::open(&store, &key, None) {
                    Ok(journal) => {
                        let pending = journal.pending() > 0;
                        FormEvents::finish(&store, &key, journal);
                        if pending {
                            FormEvents::ready(&store, key);
                        }
                    }
                    Err(error) => {
                        scan.complete = false;
                        eprintln!("Engine: a form event journal cannot be resumed: {error}")
                    }
                }
            }
            // Reap a repair on the next clean scan. A page or worker may
            // still append after a receipt, so a single empty batch alone
            // never retires a whole origin.
            if let Some(target) = target
                && scan.complete
                && let Err(error) = repair::drained(&root, &store, generation, &target)
            {
                eprintln!("Engine: cannot retire a drained form event repair: {error}");
            }
        });
    }

    pub(crate) fn retire_form_events(&mut self) {
        let generation = std::mem::take(&mut self.form_event_token);
        if generation != 0 {
            let predecessors = lock(&self.form_events).retire(generation);
            for source in predecessors {
                lock(&source).retire(generation);
            }
        }
    }

    pub(crate) fn reset_form_events(&mut self) {
        self.retire_form_events();
        self.form_events_supported = false;
        self.server_id.clear();
        if self.repair_identity.is_some() {
            lock(&self.form_events).authority = None;
        }
    }

    fn form_event_sent(&mut self, tag: &str, outcome: Result<&Object, (&str, u16)>) {
        let Some((key, request)) = request(tag, "form-events:") else {
            return;
        };
        let Some(store) = self.sender_for(key) else {
            return;
        };
        let mut owner = lock(&store);
        let Some(entry) = owner.delivery_entry(key, self.form_event_token) else {
            return;
        };
        let Some((_, batch)) = entry
            .delivery
            .in_flight
            .take_if(|(sent, _)| *sent == request)
        else {
            return;
        };
        match outcome {
            Ok(receipt) => {
                let generation = self.form_event_token;
                let journal = entry.journal.clone();
                entry.delivery.confirming = true;
                drop(owner);
                let receipt = Value::Object(receipt.clone());
                let key = key.to_owned();
                self.runtime.spawn_blocking(move || {
                    let result = journal.acknowledge(&batch, &receipt);
                    let mut owner = lock(&store);
                    drop(journal);
                    if let Some(entry) = owner.delivery_entry(&key, generation) {
                        entry.delivery.confirming = false;
                        entry.settle(result);
                    }
                    owner.release_idle(&key);
                    drop(owner);
                    FormEvents::ready(&store, key);
                });
            }
            Err((message, status)) => {
                entry.delivery.stopped = is_permanent(status);
                entry.settle(Err(if status > 0 {
                    format!("{message} (HTTP {status})")
                } else {
                    message.to_owned()
                }));
                drop(owner);
                self.form_events_due(key, self.form_event_token);
            }
        }
    }

    fn form_events_config(&mut self, tag: &str, config: Option<&Object>) {
        let Some((key, request)) = request(tag, "form-events-config:") else {
            return;
        };
        if !self.active_journals() {
            return;
        }
        let mut owner = lock(&self.form_events);
        let Some(entry) = owner.delivery_entry(key, self.form_event_token) else {
            return;
        };
        if entry.delivery.config != Some(request) {
            return;
        }
        entry.delivery.config = None;
        let Some(config) = config else {
            owner.release_idle(key);
            return;
        };
        let journal = &entry.journal;
        if json::string(config, "artifact_id") != journal.artifact
            || config.get("version") != Some(&journal.version)
        {
            eprintln!("Engine: the Host's event policy names another form");
            owner.release_idle(key);
            return;
        }
        let draft_key = config
            .get("draft_key")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if !journal.set_policy(draft_key) {
            owner.release_idle(key);
            return;
        }
        let journal = journal.clone();
        drop(owner);
        let generation = self.form_event_token;
        let (store, key) = (self.form_event_store(), key.to_owned());
        self.runtime.spawn_blocking(move || {
            if let Err(error) = journal.apply_policy() {
                eprintln!("Engine: the form's draft events are not queued: {error}");
                let mut owner = lock(&store);
                if let Some(entry) = owner.delivery_entry(&key, generation) {
                    // i18n: form card status: the form's event recording failed; {} is the error
                    entry.delivery.status = Some(tr!("Event log: {}", error));
                }
            }
            FormEvents::finish(&store, &key, journal);
            FormEvents::ready(&store, key);
        });
    }

    pub(crate) fn form_events_json(&mut self, tag: &str, object: &Object) -> bool {
        if tag.starts_with("form-events-config:") {
            self.form_events_config(tag, Some(object));
            return true;
        }
        if tag.starts_with("form-events:") {
            self.form_event_sent(tag, Ok(object));
            return true;
        }
        false
    }

    pub(crate) fn form_events_failure(&mut self, tag: &str, message: &str, status: u16) -> bool {
        if tag.starts_with("form-events-config:") {
            self.form_events_config(tag, None);
            return true;
        }
        if tag.starts_with("form-events:") {
            self.form_event_sent(tag, Err((message, status)));
            return true;
        }
        false
    }
}

fn request<'a>(tag: &'a str, prefix: &str) -> Option<(&'a str, u64)> {
    let (key, token) = tag.strip_prefix(prefix)?.rsplit_once(':')?;
    Some((key, token.parse().ok()?))
}

impl Entry {
    fn idle(&self) -> bool {
        self.pages == 0
            && self.delivery.config.is_none()
            && self.delivery.in_flight.is_none()
            && !self.delivery.confirming
            && self.delivery.status.is_none()
            && Arc::strong_count(&self.journal) == 1
            && self.journal.pending() == 0
    }

    fn acquire(&mut self, form: Option<(&str, &Value)>) -> Result<Arc<Journal>, String> {
        if let Some((artifact, version)) = form {
            if self.journal.artifact != artifact || &self.journal.version != version {
                return Err("The journal belongs to another form.".into());
            }
            self.pages += 1;
        }
        Ok(self.journal.clone())
    }

    fn settle(&mut self, result: Result<(), String>) {
        self.delivery.status = match result {
            Ok(()) => {
                self.delivery.failures = 0;
                // i18n: form card status: the form's recorded events reached the Host again
                std::mem::take(&mut self.error_shown).then(|| tr!("Event log synced"))
            }
            Err(error) => {
                eprintln!(
                    "Engine: form events for {} not synced: {error}",
                    self.journal.artifact
                );
                self.delivery.failures += 1;
                self.error_shown = true;
                // i18n: form card status: recorded events wait to reach the Host; {0} is how many, {1} the error
                Some(tr!(
                    "Event log: {0} awaiting sync ({1})",
                    self.journal.pending(),
                    error
                ))
            }
        };
    }
}
