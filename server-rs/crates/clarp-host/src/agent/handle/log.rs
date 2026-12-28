use std::sync::RwLock;

use super::super::*;

mod pages;
mod records;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;

/// Snapshot of committed delivery receipts so awake `GET /log` requests can annotate user rows
/// and serve delivery bootstrap feeds without queuing behind an in-flight agent commit (issue 848).
#[derive(Clone, Default)]
pub(in crate::agent) struct DeliverySnapshot {
    stop_generation: u64,
    head: u64,
    complete: bool,
    by_seq: BTreeMap<u64, (String, Value)>,
    by_trace: HashMap<String, Value>,
}

impl DeliverySnapshot {
    fn from_actor(actor: &Actor, agent_id: &str) -> Self {
        let query = clarp_kernel::delivery::Query {
            since: Some(0),
            bootstrap: true,
            ..Default::default()
        };
        let scope = clarp_kernel::delivery::Scope {
            server_id: String::new(),
            agent_id: agent_id.to_owned(),
            release: clarp_kernel::delivery::IN_PROCESS_RELEASE.to_owned(),
            instance: String::new(),
        };
        let top = actor.delivery(&mut [], &query, &scope);
        let stop_generation = top
            .get("delivery_stop_generation")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let head = top
            .get("delivery_until")
            .or_else(|| top.get("delivery_cursor"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let complete = !top
            .get("delivery_more")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut by_seq = BTreeMap::new();
        let mut by_trace = HashMap::new();
        if complete && let Some(updates) = top.get("delivery_updates").and_then(Value::as_array) {
            for item in updates {
                let Some(delivery) = item.get("delivery").and_then(Value::as_object) else {
                    continue;
                };
                let Some(for_obj) = delivery.get("for").and_then(Value::as_object) else {
                    continue;
                };
                let (Some(client_msg_id), Some(trace_id)) = (
                    for_obj.get("client_msg_id").and_then(Value::as_str),
                    for_obj.get("trace_id").and_then(Value::as_str),
                ) else {
                    continue;
                };
                let (Some(rev), Some(seq)) = (
                    delivery.get("rev").and_then(Value::as_u64),
                    delivery.get("seq").and_then(Value::as_u64),
                ) else {
                    continue;
                };
                let state = match delivery.get("state").and_then(Value::as_str) {
                    Some(clarp_kernel::delivery::HANDED_OVER) => "attempted",
                    Some(clarp_kernel::delivery::STOPPED) => "fenced",
                    Some(clarp_kernel::delivery::PENDING_LAUNCH) => "pending",
                    _ => continue,
                };
                let receipt = json!({
                    "state": state,
                    "agent_id": agent_id,
                    "trace_id": trace_id,
                    "client_msg_id": client_msg_id,
                    "origin": "user",
                    "sender_agent_id": "",
                    "user_stop_gen": stop_generation,
                    "rev": rev,
                    "seq": seq,
                });
                by_seq.insert(seq, (trace_id.to_owned(), receipt.clone()));
                by_trace.insert(trace_id.to_owned(), receipt);
            }
        }
        Self {
            stop_generation,
            head,
            complete,
            by_seq,
            by_trace,
        }
    }
}

struct SnapshotFeed<'a> {
    snapshot: &'a DeliverySnapshot,
}

impl clarp_kernel::delivery::Feed for SnapshotFeed<'_> {
    fn current(&self) -> u64 {
        self.snapshot.head
    }

    fn watermark(&self) -> u64 {
        0
    }

    fn generation(&self) -> i64 {
        i64::try_from(self.snapshot.stop_generation).unwrap_or(i64::MAX)
    }

    fn pointers(&self, after: u64, through: u64, cap: usize) -> Vec<(u64, String, Option<Value>)> {
        if after >= through {
            return Vec::new();
        }
        self.snapshot
            .by_seq
            .range(after + 1..=through)
            .take(cap)
            .map(|(seq, (trace, receipt))| (*seq, trace.clone(), Some(receipt.clone())))
            .collect()
    }
}

/// Read-only metadata published by an awake worker after opening or committing so concurrent
/// `/log` requests read directly from SQLite WAL without blocking behind `fsync` (issue 848).
pub(in crate::agent) struct CommittedLogSnapshot {
    engine: Arc<dyn LogEngine>,
    dir: PathBuf,
    codecs: CodecSet,
    meta: clarp_actor::DormantLogMeta,
    last_seq: clarp_ports::log::Seq,
    head_revision: u64,
    status_stop_generation: u64,
    has_drafts: bool,
    held_deliveries: usize,
    delivery: DeliverySnapshot,
}

/// Lock-free-read slot shared between an awake `Worker` and its `AgentHandle` clones.
#[derive(Default)]
pub(in crate::agent) struct CommittedLogSlot {
    snapshot: RwLock<Option<Arc<CommittedLogSnapshot>>>,
    invalidation: AtomicU64,
    /// What the reads of this log keep between them, and the invalidation it was kept at.
    kept: Mutex<(u64, clarp_actor::CommittedReads)>,
}

impl CommittedLogSlot {
    fn load(&self) -> (u64, Option<Arc<CommittedLogSnapshot>>) {
        let invalidation = self.invalidation.load(Ordering::Acquire);
        let snapshot = self
            .snapshot
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        (invalidation, snapshot)
    }

    fn store(&self, snapshot: Arc<CommittedLogSnapshot>) {
        *self
            .snapshot
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(snapshot);
    }

    fn clear(&self) {
        *self
            .snapshot
            .write()
            .unwrap_or_else(PoisonError::into_inner) = None;
        self.invalidation.fetch_add(1, Ordering::Release);
        // A read under way holds it, and drops it itself when it is done.
        if let Ok(mut kept) = self.kept.try_lock() {
            *kept = Default::default();
        }
    }

    /// Reads the log with what the reads before this one kept, where the log has not been
    /// invalidated since. They are kept while an agent rests as while it is awake: every page of
    /// a chat brought over from another Host asks for the anchors of its whole history.
    fn read_with_kept<T>(
        &self,
        invalidation: u64,
        read: impl FnOnce(&clarp_actor::CommittedReads) -> Option<T>,
    ) -> Option<T> {
        // Held from before the log is opened, so no read meets walks that are ahead of it.
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        // Taken out while it is read with: a read that fails leaves nothing half walked.
        let (kept_at, mut reads) = std::mem::take(&mut *kept);
        if kept_at != invalidation {
            reads = Default::default();
        }
        let answer = read(&reads)?;
        if self.invalidation.load(Ordering::Acquire) == invalidation {
            *kept = (invalidation, reads);
        }
        Some(answer)
    }
}

impl Worker {
    /// Publishes committed log metadata and delivery receipts for non-blocking awake WAL reads.
    pub(in crate::agent) fn publish_committed_log(&self) {
        let Some(actor) = self.actor.as_ref() else {
            self.clear_committed_log();
            return;
        };
        let status = actor.status();
        let last_seq = actor.last_seq();
        let head_revision = status.head_revision;
        let held_deliveries = actor.held_deliveries();
        let has_drafts = if status.live.is_none() {
            false
        } else if head_revision % clarp_actor::conversation::REVISION_STEP != 0 {
            true
        } else {
            actor
                .tail_of_any(1, Which::All)
                .ok()
                .and_then(|page| page.entries.into_iter().last())
                .is_some_and(|row| row.live)
        };
        let meta = actor.dormant_log_meta();
        let prev = self
            .committed_log
            .snapshot
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(prev) = prev.as_ref()
            && prev.last_seq == last_seq
            && prev.head_revision == head_revision
            && prev.status_stop_generation == status.stop_generation
            && prev.has_drafts == has_drafts
            && prev.held_deliveries == held_deliveries
            && prev.meta == meta
        {
            return;
        }
        let delivery = match prev.as_ref() {
            Some(prev)
                if prev.last_seq == last_seq
                    && prev.held_deliveries == held_deliveries
                    && prev.status_stop_generation == status.stop_generation =>
            {
                prev.delivery.clone()
            }
            _ => DeliverySnapshot::from_actor(actor, &self.setup.record.agent_id),
        };
        self.committed_log.store(Arc::new(CommittedLogSnapshot {
            engine: self.setup.engine.clone(),
            dir: self.setup.profile.dir.clone(),
            codecs: self.setup.codecs.clone(),
            meta,
            last_seq,
            head_revision,
            status_stop_generation: status.stop_generation,
            has_drafts,
            held_deliveries,
            delivery,
        }));
    }

    /// Refreshes the committed-log snapshot when a non-view write (e.g. helper-chat mark,
    /// spool cursor, job, or artifact append) advanced `last_seq` or `head_revision`.
    pub(in crate::agent) fn sync_committed_log(&self) {
        let Some(actor) = self.actor.as_ref() else {
            return;
        };
        let needs_refresh = {
            let guard = self
                .committed_log
                .snapshot
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            match guard.as_ref() {
                Some(snap) => {
                    snap.last_seq != actor.last_seq()
                        || snap.head_revision != actor.head_revision()
                        || snap.held_deliveries != actor.held_deliveries()
                }
                None => true,
            }
        };
        if needs_refresh {
            self.publish_committed_log();
        }
    }

    /// Clears the committed-log snapshot and invalidates any in-flight awake WAL readers before
    /// closing, rotating, compacting, or marking the agent broken.
    pub(in crate::agent) fn clear_committed_log(&self) {
        self.committed_log.clear();
    }
}

impl AgentHandle {
    /// Reads conversation pages for an awake agent directly from a committed read-only WAL
    /// snapshot (`LogEngine::read_committed`) without queuing behind the agent's writer thread
    /// while a slow `Send` or `SpoolChanged` commit is in flight (issue 848).
    /// Returns `None` when uncommitted in-memory drafts are needed, a first-time helper-chat
    /// mark must be written, or the log has advanced/rotated (falling back cleanly to the actor).
    pub(in crate::agent) async fn read_awake_log<T: Send + 'static>(
        &self,
        which: Which,
        needs_drafts: bool,
        read: impl FnOnce(
            &dyn clarp_ports::log::AgentLog,
            &clarp_actor::CommittedReads,
            &clarp_actor::DormantLogMeta,
            u64,
            Which,
        ) -> Result<T, ActorError>
        + Send
        + 'static,
    ) -> Option<T> {
        if self.accepting_work().is_err() {
            return None;
        }
        let view = self.view.borrow().clone();
        if view.broken.is_some() || view.glanced {
            return None;
        }
        let (invalidation_before, snapshot) = self.committed_log.load();
        let snapshot = snapshot?;
        if needs_drafts && snapshot.has_drafts {
            return None;
        }
        if which.is_helper_chat() && !snapshot.meta.helper_chat_marked {
            return None;
        }
        let effective_which = if matches!(which, Which::Chat { .. }) {
            which.of_helper(which.is_helper_chat() || snapshot.meta.helper_chat_marked)
        } else {
            which
        };
        let slot = Arc::clone(&self.committed_log);
        let result = crate::packed::run_quick(move || {
            slot.read_with_kept(invalidation_before, |reads| {
                let log = snapshot
                    .engine
                    .read_committed(&snapshot.dir, snapshot.codecs.clone())
                    .ok()?;
                if log.last_seq().ok()? != snapshot.last_seq {
                    return None;
                }
                let (meta, head) = (&snapshot.meta, snapshot.head_revision);
                read(&*log, reads, meta, head, effective_which).ok()
            })
        })
        .await
        .flatten()?;
        if self.accepting_work().is_ok()
            && self.committed_log.invalidation.load(Ordering::Acquire) == invalidation_before
            && self.view.borrow().broken.is_none()
        {
            Some(result)
        } else {
            None
        }
    }
    /// Reads conversation pages from a committed read-only snapshot of an idle dormant agent
    /// without waking its OS thread, creating a `-wal` file, or replaying its journal and books.
    /// Returns `None` if the agent is awake, opening, missing metadata, needs a first-time helper
    /// chat mark, or wakes concurrently while reading (falling back cleanly to the live actor).
    pub(in crate::agent) async fn read_dormant_log<T: Send + 'static>(
        &self,
        which: Which,
        read: impl FnOnce(
            &dyn clarp_ports::log::AgentLog,
            &clarp_actor::CommittedReads,
            &clarp_actor::DormantLogMeta,
            u64,
            Which,
        ) -> Result<T, ActorError>
        + Send
        + 'static,
    ) -> Option<T> {
        let (view, engine, dir, codecs, meta, invalidation) = {
            let view = self.view.borrow().clone();
            if view.broken.is_some()
                || view.glanced
                || view.status.live.is_some()
                || !view.status.waiting.is_empty()
            {
                return None;
            }
            let slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
            let ChannelState::Dormant(dormant) = &*slot else {
                return None;
            };
            let meta = dormant.dormant_log.as_ref()?;
            if which.is_helper_chat() && !meta.helper_chat_marked {
                return None;
            }
            (
                view,
                dormant.setup.engine.clone(),
                dormant.setup.profile.dir.clone(),
                dormant.setup.codecs.clone(),
                meta.clone(),
                self.committed_log.invalidation.load(Ordering::Acquire),
            )
        };
        let head_revision = view.status.head_revision;
        let effective_which = if matches!(which, Which::Chat { .. }) {
            which.of_helper(which.is_helper_chat() || meta.helper_chat_marked)
        } else {
            which
        };
        let slot = Arc::clone(&self.committed_log);
        let result = crate::packed::run_quick(move || {
            slot.read_with_kept(invalidation, |reads| {
                let log = engine.read_committed(&dir, codecs).ok()?;
                read(&*log, reads, &meta, head_revision, effective_which).ok()
            })
        })
        .await
        .flatten()?;
        if self.is_dormant() && Arc::ptr_eq(&self.view(), &view) {
            Some(result)
        } else {
            None
        }
    }
}
