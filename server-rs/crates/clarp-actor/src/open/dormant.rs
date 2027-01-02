use super::super::*;

/// How many artifacts are in memory at a time while only their links are looked at.
const LINKS_AT_ONCE: usize = 8;

/// read-only `/log` requests can read committed SQLite rows directly without waking the
/// agent's OS thread or replaying its journal and books.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DormantLogMeta {
    pub floor: Seq,
    /// Absent in old boot views, which still use the full walk.
    #[serde(default)]
    pub join_reads: Option<clarp_kernel::journal::JoinReads>,
    pub has_fork: bool,
    pub helper_chat_marked: bool,
    pub turn_sessions: std::collections::BTreeMap<u64, Option<String>>,
}

impl DormantLogMeta {
    pub fn turn_session(&self, turn: u64) -> Option<&str> {
        self.turn_sessions
            .range(..=turn)
            .next_back()
            .and_then(|(_, session)| session.as_deref())
    }
}

/// What the reads of one committed log keep between them, as an open actor keeps it for its
/// own: a read of a running turn walks only what was written since the last one, not the whole
/// turn again. Kept only for as long as the log is the same and is only appended to.
#[derive(Default)]
pub struct CommittedReads {
    imported: conversation::ImportedAnchors,
    anchors: conversation::AnchorCache,
}

impl CommittedReads {
    fn span<'a>(&'a self, meta: &'a DormantLogMeta, head_revision: u64) -> conversation::Span<'a> {
        conversation::Span {
            floor: meta.floor,
            head_revision,
            imported_anchors: Some(&self.imported),
            anchor_cache: Some(&self.anchors),
            join_reads: meta.join_reads.as_ref().map(|reads| reads.positions()),
        }
    }
}

fn dormant_with_sessions(
    log: &dyn AgentLog,
    meta: &DormantLogMeta,
    mut page: Page,
) -> Result<Page, ActorError> {
    let mut forked: HashMap<u64, Option<String>> = HashMap::new();
    for row in &mut page.entries {
        if let Entry::Reply(reply) = &row.entry
            && let Some(session) = &reply.backend_session
        {
            row.session = Some(session.clone());
            continue;
        }
        let Some(turn) = row.turn_number else {
            continue;
        };
        if let std::collections::hash_map::Entry::Vacant(slot) = forked.entry(turn) {
            let session = if meta.has_fork {
                log.find(&fork::turn_key(turn))?
            } else {
                None
            };
            let session =
                session.and_then(|item| serde_json::from_slice::<String>(&item.body).ok());
            slot.insert(session);
        }
        row.session = match &forked[&turn] {
            Some(session) => Some(session.clone()),
            None => meta.turn_session(turn).map(str::to_owned),
        };
    }
    Ok(page)
}

/// Reads the newest `limit` conversation items directly from a committed read-only log of a
/// dormant idle agent without instantiating an [`Actor`] or replaying books.
pub fn dormant_tail(
    log: &dyn AgentLog,
    kept: &CommittedReads,
    meta: &DormantLogMeta,
    head_revision: u64,
    limit: usize,
    which: Which,
) -> Result<Page, ActorError> {
    let span = kept.span(meta, head_revision);
    let page = conversation::tail(log, &[], span, limit, which)?;
    dormant_with_sessions(log, meta, page)
}

/// Reads up to `limit` conversation items newer than `revision` directly from a committed
/// read-only log of a dormant idle agent without waking the actor.
pub fn dormant_after(
    log: &dyn AgentLog,
    kept: &CommittedReads,
    meta: &DormantLogMeta,
    head_revision: u64,
    revision: u64,
    limit: usize,
    which: Which,
) -> Result<Page, ActorError> {
    let span = kept.span(meta, head_revision);
    let page = conversation::after(log, revision, &[], span, limit, which)?;
    dormant_with_sessions(log, meta, page)
}

/// Reads up to `limit` conversation items older than `id` directly from a committed read-only
/// log of a dormant idle agent without waking the actor.
pub fn dormant_before(
    log: &dyn AgentLog,
    kept: &CommittedReads,
    meta: &DormantLogMeta,
    head_revision: u64,
    id: &str,
    limit: usize,
    which: Which,
) -> Result<Option<Page>, ActorError> {
    let Some(position) = log.position(id)? else {
        return Ok(None);
    };
    let span = kept.span(meta, head_revision);
    let page = conversation::older(log, position, &[], span, limit, which)?;
    dormant_with_sessions(log, meta, page).map(Some)
}

/// Computes `GET /log` delivery fields for a dormant idle agent with no live or queued turns
/// (whose delivery table is empty at the agent's `stop_generation`) without waking the actor.
pub fn dormant_delivery(
    agent_id: &str,
    stop_generation: u64,
    turns: &mut [serde_json::Value],
    query: &clarp_kernel::delivery::Query,
    scope: &clarp_kernel::delivery::Scope,
) -> serde_json::Map<String, serde_json::Value> {
    let empty = deliveries::Deliveries::default();
    let feed = empty.feed(agent_id, stop_generation);
    clarp_kernel::delivery::answer(&feed, scope, turns, query, |_| None)
}

/// Cursor over one log kind's ascending `seq` stream for indexed multi-kind book replay.
pub(super) struct BookKindCursor {
    kind: u16,
    after: Seq,
    page: std::vec::IntoIter<Item>,
    head: Option<Item>,
    done: bool,
}

impl BookKindCursor {
    pub(crate) fn open(log: &dyn AgentLog, kind: u16) -> Result<Self, ActorError> {
        let mut cursor = Self {
            kind,
            after: 0,
            page: Vec::new().into_iter(),
            head: None,
            done: false,
        };
        cursor.advance(log)?;
        Ok(cursor)
    }

    pub(crate) fn advance(&mut self, log: &dyn AgentLog) -> Result<(), ActorError> {
        if let Some(item) = self.page.next() {
            self.head = Some(item);
            return Ok(());
        }
        if self.done {
            self.head = None;
            return Ok(());
        }
        let fetched = log.read_after(self.after, Kinds::only(self.kind), BOOK_REPLAY_WINDOW)?;
        if let Some(last) = fetched.last() {
            self.after = last.seq;
            self.done = fetched.len() < BOOK_REPLAY_WINDOW;
            self.page = fetched.into_iter();
            self.head = self.page.next();
        } else {
            self.done = true;
            self.head = None;
        }
        Ok(())
    }

    pub(crate) fn peek_seq(&self) -> Option<Seq> {
        self.head.as_ref().map(|item| item.seq)
    }

    pub(crate) fn take(&mut self, log: &dyn AgentLog) -> Result<Option<Item>, ActorError> {
        let item = self.head.take();
        if item.is_some() {
            self.advance(log)?;
        }
        Ok(item)
    }
}

/// What this item says, as a record of its kind.
fn record_in<R: serde::de::DeserializeOwned>(item: &Item) -> Result<R, ActorError> {
    serde_json::from_slice(&item.body).map_err(|error| {
        ActorError::Corrupt(format!(
            "log item {} is not the record its kind {} says: {error}",
            item.seq, item.kind
        ))
    })
}

/// Hands over every record of one kind that the log has, oldest first. Items of the same
/// range that a newer build wrote in a kind of its own are passed over.
pub(crate) fn records<R: serde::de::DeserializeOwned>(
    log: &dyn AgentLog,
    kinds: Kinds,
    kind: u16,
    mut take: impl FnMut(R),
) -> Result<(), ActorError> {
    let mut after = 0;
    loop {
        let page = log.read_after(after, kinds, BOOK_REPLAY_WINDOW)?;
        let Some(last) = page.last() else {
            return Ok(());
        };
        let done = page.len() < BOOK_REPLAY_WINDOW;
        after = last.seq;
        for item in page.iter().filter(|item| item.kind == kind) {
            take(record_in(item)?);
        }
        if done {
            return Ok(());
        }
    }
}

/// Hands over what the log says last of each of the agent's artifacts, newest first, and passes
/// over all that it said of one before: by its key, inside the store, before blob decompression or
/// JSON parsing. `at_once`: how many records are looked at together.
fn last_of_each_artifact<R: serde::de::DeserializeOwned>(
    log: &dyn AgentLog,
    at_once: usize,
    mut take: impl FnMut(R),
) -> Result<(), ActorError> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut before = Seq::MAX;
    loop {
        let mut is_last = |key: Option<&str>| match key {
            Some(key) if seen.contains(key) => false,
            Some(key) => seen.insert(key.to_owned()),
            None => true,
        };
        let (page, scanned, oldest) =
            log.read_before_filtered(before, kind::ARTIFACT, at_once, &mut is_last)?;
        for item in page {
            take(record_in(&item)?);
        }
        match oldest {
            Some(oldest) if scanned == at_once => before = oldest,
            _ => return Ok(()),
        }
    }
}

/// What the agent's artifacts are and were, as its log says it.
pub fn artifact_book(log: &dyn AgentLog) -> Result<ArtifactBook, ActorError> {
    // ArtifactBook::apply_owned is pure last-write-wins per artifact_id.
    let mut artifacts = ArtifactBook::new();
    last_of_each_artifact(log, ARTIFACT_REPLAY_WINDOW, |record: ArtifactRecord| {
        if artifacts.any(&record.artifact.artifact_id).is_none() {
            artifacts.apply_owned(record);
        }
    })?;
    records(
        log,
        Kinds::only(kind::ARTIFACT_REVISION),
        kind::ARTIFACT_REVISION,
        |revision: RevisionRecord| artifacts.apply_revision(revision),
    )?;
    artifacts.number_histories();
    Ok(artifacts)
}

/// Where the agent's artifacts are shared ([`Artifact::org_sync`]), of those that were not thrown
/// away. Nothing else of them is kept in memory: for whoever looks through many logs.
///
/// [`Artifact::org_sync`]: clarp_kernel::artifacts::Artifact::org_sync
pub fn artifact_links(log: &dyn AgentLog) -> Result<Vec<serde_json::Value>, ActorError> {
    #[derive(serde::Deserialize)]
    struct Record {
        artifact: Linked,
    }
    #[derive(serde::Deserialize)]
    struct Linked {
        artifact_id: String,
        #[serde(default)]
        deleted_at: Option<i64>,
        #[serde(default)]
        org_sync: Option<serde_json::Value>,
    }
    let (mut links, mut seen) = (Vec::new(), HashSet::new());
    last_of_each_artifact(log, LINKS_AT_ONCE, |Record { artifact }: Record| {
        if seen.insert(artifact.artifact_id) && artifact.deleted_at.is_none() {
            links.extend(artifact.org_sync);
        }
    })?;
    Ok(links)
}

/// These of the agent's artifacts, as its log says them last, for whoever does not open the agent
/// for them. One that was thrown away is left out.
pub fn artifacts_named(log: &dyn AgentLog, ids: &[String]) -> Result<Vec<Artifact>, ActorError> {
    let mut named = Vec::new();
    for id in ids {
        let item = log.find(&artifact_key(id))?;
        if let Some(item) = item.filter(|item| item.kind == kind::ARTIFACT) {
            let record: ArtifactRecord = record_in(&item)?;
            named.push(record.artifact);
        }
    }
    named.retain(|artifact| artifact.deleted_at.is_none());
    Ok(named)
}

/// What the log's items about one artifact are found by.
pub(crate) fn artifact_key(artifact_id: &str) -> String {
    format!("a-{artifact_id}")
}

/// A record of one of the agent's books, as an item of its log.
pub(crate) fn record_item<R: serde::Serialize>(
    kind: u16,
    key: String,
    record: &R,
    now_ms: i64,
) -> Result<NewItem, ActorError> {
    let body = serde_json::to_vec(record).map_err(|error| {
        ActorError::Corrupt(format!(
            "a record of kind {kind} could not be written: {error}"
        ))
    })?;
    Ok(NewItem::new(kind, now_ms, body).keyed(key))
}

/// The process can write while it is being retired. Keep the shim's lifecycle records
/// so its exit settles the turn, along with output recorded before the Stop. A lane's
/// confirmed reading is the one other record that still counts ([`steering::State::confirmed_read`]).
pub(crate) fn after_stop(record: &Record, stopped_at: Option<i64>) -> bool {
    !matches!(record.entry, Line::Shim(_)) && stopped_at.is_some_and(|at| record.t >= at)
}

pub(crate) fn io_error(what: &Path, error: std::io::Error) -> ActorError {
    ActorError::Io(format!("{}: {error}", what.display()))
}

/// Writes a file so that it is there whole or not at all.
/// Used for ephemeral turn stdin files whose prompt is already durably committed in `log.db`,
/// so atomic rename publishes the complete file without an extra synchronous disk fsync per send.
pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> Result<(), ActorError> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|error| io_error(dir, error))?;
    }
    let partial = path.with_extension("partial");
    let mut file = std::fs::File::create(&partial).map_err(|error| io_error(&partial, error))?;
    file.write_all(bytes)
        .map_err(|error| io_error(&partial, error))?;
    drop(file);
    std::fs::rename(&partial, path).map_err(|error| io_error(path, error))
}
