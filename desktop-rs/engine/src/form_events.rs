//! HTML form telemetry (iOS 2741+, Host feature `html_form_events`): the
//! loopback page's `window.clarpForm.log(event)` lands in a durable journal
//! per form (`clarp_core::form_events`), and the engine sends it to the Host
//! it was logged against with the app's own credential: batches a second
//! after a burst, retries with backoff, and again after a restart. It never
//! starts a turn or submits answers. A form whose Host follows a draft array
//! (`clarp-agent-artifacts form-events ID --draft-key KEY`) has that array's
//! new entries imported the same way.

mod journal;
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
    opened: bool,
    error_shown: bool,
    delivery: Delivery,
}

// Accepted address changes live with this desktop session, independently of
// whether a peer engine or page is still alive. Nothing on disk authorizes a
// redirect on the next launch.
type Repairs = Arc<Mutex<HashMap<String, String>>>;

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
    repairs: Repairs,
    predecessors: Vec<FormEventStore>,
    verified_repair: Option<String>,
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
            if let Some(entry) = owner.logs.get(key) {
                return Ok(entry.journal.clone());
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
            if let Ok(journal) = &result {
                owner.logs.insert(
                    key.to_owned(),
                    Entry {
                        journal: journal.clone(),
                        opened: false,
                        error_shown: false,
                        delivery: Delivery::default(),
                    },
                );
            }
        }
        result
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

    /// Loopback writes only take the owner lock to obtain the journal.
    pub fn log_to(
        store: &FormEventStore,
        key: &str,
        event: &Value,
        event_id: &str,
        origin: &str,
    ) -> Result<(), String> {
        let journal = lock(store).journal(key, origin)?;
        journal.log(event, event_id)
    }

    pub fn draft_to(
        store: &FormEventStore,
        key: &str,
        values: &Value,
        origin: &str,
    ) -> Result<usize, String> {
        let journal = lock(store).journal(key, origin)?;
        let result = journal.draft(values);
        if result.is_err() && journal.pending() > 0 {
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
            && owner.origin == self.form_event_origin()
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
        let journal = FormEvents::open(&self.form_events, &key, Some((artifact_id, version)))?;
        if journal.artifact != artifact_id || &journal.version != version {
            return Err("The journal belongs to another form.".into());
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
        let Some(entry) = owner.logs.get_mut(key) else {
            return;
        };
        entry.opened = true;
        if entry.delivery.config.is_some() {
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
        let Some(entry) = owner.logs.get_mut(key) else {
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
        let Some(entry) = owner.logs.get_mut(key) else {
            return;
        };
        // Disk completions carry the connection generation. Only a distinct
        // live timer token below may actually dispatch a batch.
        if token == self.form_event_token {
            let status = entry.delivery.status.take();
            let journal = entry.journal.clone();
            drop(owner);
            if let Some(status) = status
                && Arc::ptr_eq(&store, &self.form_events)
                && self
                    .form_owner(&journal.artifact)
                    .is_some_and(|owner| Arc::ptr_eq(&owner.form_events, &store))
                && self.owner_ref(&journal.artifact).is_none()
                && self
                    .artifact_row(&journal.artifact)
                    .is_some_and(|row| row["version"] == journal.version)
            {
                self.set_artifact_status(&journal.artifact, &status);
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
        if self.active_journals() {
            return;
        }
        self.form_event_token = 0;
        // A repair candidate can answer server-info before it is accepted.
        if let Some(expected) = &self.repair_identity {
            lock(&self.form_events).verified_repair = (!expected.is_empty()
                && clarp_net::probe::same_host(info, expected))
            .then(|| expected.clone());
        } else if !self.peer && self.form_events_supported {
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
        let (root, repairs) = {
            let primary = lock(primary);
            (primary.root.clone(), primary.repairs.clone())
        };
        if self.active_journals() && lock(&self.form_events).root == root {
            return;
        }
        self.form_event_token = 0;
        let Some(root) = root else {
            self.form_events = store(None);
            return;
        };
        let origin = self.form_event_origin();
        let predecessors: Vec<_> = {
            let mut moves = lock(&repairs);
            // Returning to a recorded address restores its own sender.
            moves.remove(&origin);
            moves
                .iter()
                .filter(|(_, target)| target.as_str() == origin)
                .map(|(old, _)| shared(root.clone(), old))
                .collect()
        };
        self.form_events = shared(root, &origin);
        {
            let mut owner = lock(&self.form_events);
            owner.repairs = repairs;
            owner.predecessors = predecessors.clone();
        }
        self.form_event_token = token();
        self.resume_form_events(&self.form_events, true);
        for source in predecessors {
            lock(&source).predecessors.clear();
            self.resume_form_events(&source, false);
        }
    }

    /// Called only when accepting a live repair whose server-info matched
    /// the previously paired identity. A matching id seen on an unrelated
    /// connection is never sufficient to move a queue.
    pub(crate) fn accept_form_event_repair(&mut self, previous: &Engine, primary: &FormEventStore) {
        let Some(expected) = self.repair_identity.as_deref() else {
            return;
        };
        if !self.form_events_supported
            || lock(&self.form_events).verified_repair.as_deref() != Some(expected)
        {
            return;
        }
        let Some(root) = lock(primary).root.clone() else {
            return;
        };
        if !previous.server_id.is_empty() && previous.server_id != expected {
            eprintln!(
                "Engine: form events retained at the previous address after a change of Host identity"
            );
            return;
        }
        let old = format!("{expected}|{}", previous.base_url);
        let new = self.form_event_origin();
        if old == new {
            // Keep the writer alive across replacement even without a page.
            self.form_events = shared(root, &old);
            return;
        }
        let repairs = lock(primary).repairs.clone();
        let mut moves = lock(&repairs);
        moves.remove(&new);
        for target in moves.values_mut() {
            if target.as_str() == old {
                target.clone_from(&new);
            }
        }
        moves.insert(old, new);
    }

    fn resume_form_events(&self, store: &FormEventStore, current: bool) {
        let generation = self.form_event_token;
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let (root, origin, keys) = {
            let mut owner = lock(store);
            let Some(root) = owner.root.clone() else {
                return;
            };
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
            let mut keys = Vec::new();
            for (key, entry) in &mut owner.logs {
                entry.delivery = Delivery::default();
                keys.push((key.clone(), entry.opened));
            }
            (root, owner.origin.clone(), keys)
        };
        for (key, opened) in keys {
            if current && opened {
                self.refresh_policy(&key);
            }
            FormEvents::ready(store, key);
        }
        let store = store.clone();
        self.runtime.spawn_blocking(move || {
            for key in journal::candidates(&root, &origin) {
                {
                    let owner = lock(&store);
                    if owner.generation != generation {
                        break;
                    }
                    if owner.logs.contains_key(&key) {
                        continue;
                    }
                }
                match FormEvents::open(&store, &key, None) {
                    Ok(journal) if journal.pending() > 0 => FormEvents::ready(&store, key),
                    Ok(_) => {}
                    Err(error) => {
                        eprintln!("Engine: a form event journal cannot be resumed: {error}")
                    }
                }
            }
        });
    }

    pub(crate) fn reset_form_events(&mut self) {
        self.form_event_token = 0;
        self.form_events_supported = false;
        self.server_id.clear();
        if self.repair_identity.is_some() {
            lock(&self.form_events).verified_repair = None;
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
        let Some(entry) = owner.logs.get_mut(key) else {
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
                    if owner.generation == generation
                        && let Some(entry) = owner.logs.get_mut(&key)
                    {
                        entry.delivery.confirming = false;
                        entry.settle(result);
                    }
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
        let Some(entry) = owner.logs.get_mut(key) else {
            return;
        };
        if entry.delivery.config != Some(request) {
            return;
        }
        entry.delivery.config = None;
        let Some(config) = config else { return };
        let journal = entry.journal.clone();
        if json::string(config, "artifact_id") != journal.artifact
            || config.get("version") != Some(&journal.version)
        {
            eprintln!("Engine: the Host's event policy names another form");
            return;
        }
        let draft_key = config
            .get("draft_key")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if !journal.set_policy(draft_key) {
            return;
        }
        drop(owner);
        let generation = self.form_event_token;
        let (store, key) = (self.form_event_store(), key.to_owned());
        self.runtime.spawn_blocking(move || {
            if let Err(error) = journal.apply_policy() {
                eprintln!("Engine: the form's draft events are not queued: {error}");
                let mut owner = lock(&store);
                if owner.generation == generation
                    && let Some(entry) = owner.logs.get_mut(&key)
                {
                    // i18n: form card status: the form's event recording failed; {} is the error
                    entry.delivery.status = Some(tr!("Event log: {}", error));
                }
            }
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
