//! Conversation tail, older/after pagination, hidden-run gap counts, and revision lookup.

use std::collections::{BTreeSet, HashMap};

use clarp_kernel::conversation::Entry;
use clarp_kernel::journal::kind;
use clarp_ports::log::{AgentLog, Item, Seq};

use super::anchors::AnchorCache;
use super::imported_anchors::ImportedAnchors;
use super::reader::{Reader, rows, rows_with};
use super::{CHUNK, Draft, HiddenRun, Page, Place, REVISION_STEP, Versioned, Which, corrupt};
use crate::ActorError;

/// Where a conversation begins and how far it has got: what was written up to `floor` is
/// of a conversation that ended when the agent was started again, and is no part of what a
/// chat shows.
#[derive(Clone, Copy, Default)]
pub(crate) struct Span<'a> {
    pub floor: Seq,
    pub head_revision: u64,
    pub imported_anchors: Option<&'a ImportedAnchors>,
    /// The actor's walks of its newest turns ([`AnchorCache`]).
    pub anchor_cache: Option<&'a AnchorCache>,
    pub join_reads: Option<&'a [Seq]>,
}

const COUNT_CAP: usize = 100;
const COUNT_ROW_CAP: usize = 400;

#[derive(Default)]
pub(super) struct Counting {
    pub(super) run: HiddenRun,
    rows: usize,
    turns: BTreeSet<u64>,
    imported_traces: BTreeSet<String>,
}

impl Counting {
    pub(super) fn push(&mut self, entry: &Entry, turn: Option<u64>, sender: String) {
        let text = match entry {
            Entry::Message(message) => message.text.as_str(),
            Entry::Reply(reply) => reply.text.as_str(),
            Entry::Imported(row)
                if matches!(row.row["role"].as_str(), Some("user" | "assistant"))
                    && row.row["tool_name"].as_str().unwrap_or("").is_empty() =>
            {
                row.row["text"].as_str().unwrap_or("")
            }
            _ => "",
        };
        let counted = !text.trim().is_empty();
        if self.rows == COUNT_ROW_CAP || (counted && self.run.messages == COUNT_CAP) {
            self.run.capped |= counted;
            return;
        }
        self.rows += 1;
        self.run.messages += usize::from(counted);
        if let Some(turn) = turn {
            self.turns.insert(turn);
        } else if let Entry::Imported(imported) = entry {
            let trace = imported.row["trace_id"].as_str().unwrap_or_default();
            self.imported_traces.insert(trace.to_owned());
        }
        if !sender.is_empty() {
            self.run.senders.insert(sender);
        }
    }

    pub(super) fn finish(mut self) -> Option<HiddenRun> {
        self.run.exchanges = self.turns.len() + self.imported_traces.len();
        (self.rows > 0).then_some(self.run)
    }
}

/// How many rows a walk reads next when `size` were not enough. What it looks for is nearly always
/// a few rows away, and every row read is decompressed.
fn wider(size: usize) -> usize {
    size.saturating_mul(4).clamp(8, CHUNK)
}

/// How many rows to read next for a page that lacks `missing` more, where its reader got `kept` of
/// the `scanned` rows read so far: what that share asks for and a quarter more.
fn to_fill(missing: usize, scanned: usize, kept: usize) -> usize {
    if kept == 0 {
        return CHUNK;
    }
    let expected = missing.saturating_mul(scanned).div_ceil(kept);
    expected.saturating_add(expected / 4).clamp(8, CHUNK)
}

/// Nearest hidden rows until the next visible row of the chat.
fn adjacent(
    reader: &mut Reader<'_>,
    floor: Seq,
    mut cursor: Seq,
    forward: bool,
    which: Which,
    bound_look_back: bool,
) -> Result<Counting, ActorError> {
    let mut counted = Counting::default();
    let mut budget = if bound_look_back {
        COUNT_ROW_CAP + 1
    } else {
        usize::MAX
    };
    let mut size = 1;
    loop {
        let items = if forward {
            reader.log.read_after(cursor, kind::ROWS, size)?
        } else {
            let mut items = reader.log.read_before(cursor, kind::ROWS, size)?;
            items.reverse();
            items
        };
        let end = items.len() < size;
        for item in &items {
            cursor = item.seq;
            if cursor <= floor || reader.shows(cursor) {
                return Ok(counted);
            }
            let Some(entry) = Entry::from_item(item).map_err(|why| corrupt(item, why))? else {
                continue;
            };
            let sender = if which.skips_form_answer(entry.id()) {
                None
            } else {
                reader.hidden(item, &entry)?
            };
            if sender.is_none() && which.keeps(&entry) {
                return Ok(counted);
            }
            budget -= 1;
            if budget == 0 {
                counted.run.capped = true;
                return Ok(counted);
            }
            if let Some(sender) = sender {
                counted.push(&entry, item.turn.or(entry.turn()), sender);
                if counted.run.capped {
                    return Ok(counted);
                }
            }
        }
        if end {
            return Ok(counted);
        }
        size = wider(size).min(budget);
    }
}

/// On a delta or an empty tail page, find the newest visible row without walking
/// an arbitrarily long hidden suffix. The extra row is the exclusive cut for the count.
fn tail_boundary(
    reader: &mut Reader<'_>,
    floor: Seq,
    which: Which,
) -> Result<(Seq, bool), ActorError> {
    let mut cursor = Seq::MAX;
    let mut remaining = COUNT_ROW_CAP + 1;
    let mut size = 1;
    loop {
        let items = reader.log.read_before(cursor, kind::ROWS, size)?;
        let end = items.len() < size;
        for item in items.into_iter().rev() {
            cursor = item.seq;
            if cursor <= floor {
                return Ok((floor, false));
            }
            if reader.keeps_item(&item, which)? {
                return Ok((cursor, false));
            }
            remaining -= 1;
            if remaining == 0 {
                return Ok((cursor, true));
            }
        }
        if end {
            return Ok((floor, false));
        }
        size = wider(size).min(remaining);
    }
}

type Gaps = (HashMap<String, HiddenRun>, Option<HiddenRun>);

/// `reader`: the one that read the page, so what it knows of the page's turns is not read again.
pub(super) fn gaps(
    reader: &mut Reader<'_>,
    entries: &[Versioned],
    drafts: &[Draft],
    floor: Seq,
    which: Which,
    tail: bool,
    walked: Option<&Walked>,
) -> Result<Gaps, ActorError> {
    // The rows of one walk have nothing between them that the walk did not pass.
    let contiguous = walked.is_some();
    if !which.hides() {
        return Ok((HashMap::new(), None));
    }
    let mut before = HashMap::new();
    let mut saw_draft = false;
    let mut last_stored = None;
    for row in entries {
        let position = if row.live {
            if saw_draft {
                continue;
            }
            saw_draft = true;
            Seq::MAX
        } else {
            let Some(position) = reader.log.position(row.entry.id())? else {
                continue;
            };
            position
        };
        let bound = !contiguous || last_stored.is_none();
        let gap = match walked.and_then(|walked| walked.gaps.get(&position)) {
            Some(run) => run.clone(),
            None => adjacent(reader, floor, position, false, which, bound)?.finish(),
        };
        if let Some(run) = gap {
            before.insert(row.entry.id().to_owned(), run);
        }
        if contiguous && !row.live {
            last_stored = Some(position);
        }
    }
    let after = if tail {
        let (start, cut) = match last_stored {
            Some(position) => (position, false),
            None => tail_boundary(reader, floor, which)?,
        };
        let mut counted = adjacent(reader, floor, start, true, which, false)?;
        counted.run.capped |= cut;
        for draft in drafts.iter().filter(|draft| draft.published()) {
            let visible = draft.versioned();
            if let Some(sender) = reader.draft_mark(draft)? {
                counted.push(&visible.entry, Some(draft.turn), sender);
            } else if which.keeps(&visible.entry) {
                counted = Counting::default();
            }
        }
        counted.finish()
    } else {
        None
    };
    Ok((before, after))
}

/// The newest `limit` things, in the order a chat shows them, with the replies being written.
pub(crate) fn tail(
    log: &dyn AgentLog,
    drafts: &[Draft],
    span: Span<'_>,
    limit: usize,
    which: Which,
) -> Result<Page, ActorError> {
    older(log, Seq::MAX, drafts, span, limit, which)
}

/// The rows a walk back through the log kept for its reader.
#[derive(Default)]
pub(super) struct Walked {
    /// Oldest first.
    items: Vec<Item>,
    has_more: bool,
    /// Complete counts immediately before each kept position. Some rows of a
    /// page can have been written again outside it, so key these by seq, not id.
    gaps: HashMap<Seq, Option<HiddenRun>>,
}

/// As the page walks backwards, count a hidden run from its already decoded rows.
/// Only trust a count we saw all the way to a visible neighbor. At a filtered
/// row, a cap, or a page boundary, leave the ordinary bounded walk in charge.
#[derive(Default)]
struct GapCounter {
    pending: Option<(Seq, Counting)>,
    complete: HashMap<Seq, Option<HiddenRun>>,
}

impl GapCounter {
    fn visit(
        &mut self,
        judge: &mut Reader<'_>,
        which: Which,
        item: &Item,
        kept: bool,
        skipped: Option<&Entry>,
    ) -> Result<(), ActorError> {
        if let Some((at, mut count)) = self.pending.take() {
            if judge.shows(item.seq) {
                self.complete.insert(at, count.finish());
            } else if let Some(entry) = skipped
                && which.keeps(entry)
                && let Some(sender) = judge.hidden(item, entry)?
            {
                count.push(entry, item.turn.or(entry.turn()), sender);
                if !count.run.capped && count.rows < COUNT_ROW_CAP {
                    self.pending = Some((at, count));
                }
            }
        }
        if kept {
            self.pending = Some((item.seq, Counting::default()));
        }
        Ok(())
    }
}

/// The newest `limit` items of rows before `before` and after `floor` that this reader
/// gets, and whether there are more before them.
fn items_before(
    judge: &mut Reader<'_>,
    (before, floor): (Seq, Seq),
    limit: usize,
    which: Which,
) -> Result<Walked, ActorError> {
    if which == Which::All {
        let mut items = judge
            .log
            .read_before(before, kind::ROWS, limit.saturating_add(1))?;
        items.retain(|item| item.seq > floor);
        let has_more = items.len() > limit;
        if has_more {
            items.remove(0);
        }
        return Ok(Walked {
            items,
            has_more,
            ..Walked::default()
        });
    }
    // Some are left out: read back until the page is full, or there is nothing older.
    let mut kept: Vec<Item> = Vec::new(); // the newest first
    let mut counter = GapCounter::default();
    let mut cursor = before;
    // Small conversation pages need only a few turns. Widen if most of the
    // first rows turn out to be work rather than answers.
    let per_row = if which.conversation_only().is_some() {
        3
    } else {
        1
    };
    let mut chunk = limit
        .saturating_add(1)
        .saturating_mul(per_row)
        .clamp(8, CHUNK);
    let mut scanned = 0usize;
    loop {
        let items = judge.log.read_before(cursor, kind::ROWS, chunk)?;
        let Some(oldest) = items.first() else {
            break;
        };
        cursor = oldest.seq;
        // The conversation begins after the floor: nothing older is read.
        let whole = items.len() == chunk && oldest.seq > floor;
        scanned += items.len();
        for item in items.into_iter().rev() {
            if kept.len() > limit {
                break;
            }
            if item.seq <= floor {
                break;
            }
            let (keep, skipped) = judge.filter_item(&item, which)?;
            if which.hides() {
                counter.visit(judge, which, &item, keep, skipped.as_ref())?;
            }
            if keep {
                kept.push(item);
            }
        }
        if kept.len() > limit || !whole {
            break;
        }
        chunk = to_fill(limit.saturating_add(1) - kept.len(), scanned, kept.len());
    }
    let has_more = kept.len() > limit;
    if has_more {
        kept.pop();
    }
    kept.reverse();
    Ok(Walked {
        items: kept,
        has_more,
        gaps: counter.complete,
    })
}

/// The `limit` things before position `before`, in the order a chat shows them.
pub(crate) fn older(
    log: &dyn AgentLog,
    before: Seq,
    drafts: &[Draft],
    span: Span<'_>,
    limit: usize,
    which: Which,
) -> Result<Page, ActorError> {
    let head_revision = span.head_revision;
    let mut reader = Reader::new(log).with_span(span).reading(which);
    // A reply being written belongs at the tail, not on an older filtered page.
    let mut live = Vec::new();
    if !which.hides() || before == Seq::MAX {
        for draft in drafts.iter().filter(|draft| draft.published()) {
            let mut shown = draft.versioned();
            shown.coordination = reader.draft_mark(draft)?;
            if which.keeps_row(&shown) {
                live.push(shown);
            }
        }
    }
    let stored_limit = if which.hides() {
        limit.saturating_sub(live.len())
    } else {
        limit
    };
    let walked = items_before(&mut reader, (before, span.floor), stored_limit, which)?;
    let mut has_more = walked.has_more;
    let mut entries = rows_with(&mut reader, &walked.items, Place::First, which)?;
    live.retain(|shown| {
        !entries
            .iter()
            .any(|known| known.entry.id() == shown.entry.id())
    });
    entries.extend(live);
    if which.hides() && entries.len() > limit {
        entries.drain(..entries.len() - limit);
        has_more = true;
    }
    let tail = before == Seq::MAX;
    let (hidden_before, hidden_after) = gaps(
        &mut reader,
        &entries,
        drafts,
        span.floor,
        which,
        tail,
        Some(&walked),
    )?;
    Ok(Page {
        entries,
        latest_revision: head_revision,
        has_more,
        head_revision,
        begins_after: span.floor * REVISION_STEP,
        hidden_before,
        hidden_after,
        helper_chat: which.is_helper_chat(),
    })
}

/// The revision the conversation had at a time: that of the newest thing of it that was
/// written at or before `ts_ms`, and where the conversation begins when everything in it is
/// newer. What is newer than this revision ([`after`]) is what was written after that time.
/// A log is in the order it was written, so the times in it do not go back, and the place
/// is searched for and not read up to: a few items, however long the conversation.
pub(crate) fn revision_at(
    log: &dyn AgentLog,
    span: Span<'_>,
    ts_ms: i64,
) -> Result<u64, ActorError> {
    // Everything up to `low` was written by then; everything from `high` on, after.
    let (mut low, mut high) = (span.floor, log.last_seq()?.saturating_add(1));
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        match log.read_after(middle - 1, kind::CONVERSATION, 1)?.first() {
            Some(item) if item.seq < high && item.ts_ms <= ts_ms => low = item.seq,
            _ => high = middle,
        }
    }
    Ok(low * REVISION_STEP)
}

/// The items after position `from` that a page of up to `limit` things reads, oldest first;
/// whether there are more after them; and the cursor where reading stopped. What this reader
/// does not get is passed over, and the cursor passes over it too: it is not read again.
fn items_after(
    judge: &mut Reader<'_>,
    mut from: Seq,
    limit: usize,
    which: Which,
) -> Result<(Vec<Item>, bool, Option<u64>), ActorError> {
    let mut items: Vec<Item> = Vec::new();
    let mut cursor = None;
    let mut at_a_time = if which == Which::All {
        limit.saturating_add(1)
    } else {
        limit.saturating_add(1).max(8)
    };
    loop {
        let chunk = judge.log.read_after(from, kind::CONVERSATION, at_a_time)?;
        let whole = chunk.len() == at_a_time;
        for item in chunk {
            from = item.seq;
            if judge.keeps_item(&item, which)? {
                if items.len() == limit {
                    return Ok((items, true, cursor));
                }
                items.push(item);
            }
            cursor = Some(from * REVISION_STEP);
        }
        if !whole {
            return Ok((items, false, cursor));
        }
        at_a_time = at_a_time.max(CHUNK);
    }
}

/// Up to `limit` things that are newer than `revision`, in the order they changed.
pub(crate) fn after(
    log: &dyn AgentLog,
    revision: u64,
    drafts: &[Draft],
    span: Span<'_>,
    limit: usize,
    which: Which,
) -> Result<Page, ActorError> {
    let head_revision = span.head_revision;
    let mut reader = Reader::new(log).with_span(span).reading(which);
    let mut from = (revision / REVISION_STEP).max(span.floor);
    let (mut entries, latest_revision, has_more) = loop {
        let (items, has_more, cursor) = items_after(&mut reader, from, limit, which)?;
        let mut entries = rows_with(&mut reader, &items, Place::Newest, which)?;
        if !has_more {
            for draft in drafts.iter().filter(|draft| draft.published()) {
                let mut shown = draft.versioned();
                shown.coordination = reader.draft_mark(draft)?;
                if draft.revision > revision && which.keeps_row(&shown) {
                    entries.push(shown);
                }
            }
            if which.hides() && entries.len() > limit {
                entries.sort_unstable_by_key(|row| row.revision);
                entries.truncate(limit);
                let last = entries.last().map_or(revision, |row| row.revision);
                break (entries, last, true);
            }
            break (entries, head_revision.max(revision), false);
        }
        // There is more in the log than this page: the cursor stops at what was read. A row
        // is read as it is now; one whose newest part lies beyond what this page read is
        // left out of it, and comes once, on the page that reaches that part. So no row of a
        // page is newer than its cursor, and whoever takes a row's revision for a cursor
        // passes over nothing.
        let cursor = cursor.unwrap_or(revision);
        entries.retain(|row| row.revision <= cursor);
        // A page that says there is more is never empty: a reader could take it for the end.
        // Where every row it read was left for a later page (the parts of one long reply),
        // it reads on from its cursor, as far as the head at the most.
        if entries.is_empty() && cursor / REVISION_STEP > from {
            from = cursor / REVISION_STEP;
            continue;
        }
        break (entries, cursor, true);
    };
    // Changes in the order of their revisions: a reply being written took its revision when
    // it last grew, and what was stored since stands above it.
    entries.sort_by_key(|row| row.revision);
    let (hidden_before, hidden_after) =
        gaps(&mut reader, &entries, drafts, span.floor, which, true, None)?;
    Ok(Page {
        entries,
        latest_revision,
        has_more,
        head_revision,
        begins_after: span.floor * REVISION_STEP,
        hidden_before,
        hidden_after,
        helper_chat: which.is_helper_chat(),
    })
}

/// At creation, a delegate starts just before the newest `offset` distinct
/// rows, across the owner's conversations. A row edited late counts at its
/// latest revision. Read backwards until older items cannot change the answer.
pub(crate) fn delegation_baseline(
    log: &dyn AgentLog,
    drafts: &[Draft],
    offset: usize,
) -> Result<i64, ActorError> {
    let mut before = Seq::MAX;
    let mut revisions = std::collections::HashMap::new();
    for draft in drafts.iter().filter(|draft| draft.published()) {
        revisions.insert(draft.id.clone(), draft.revision);
    }
    loop {
        let part = log.read_before(before, kind::CONVERSATION, CHUNK)?;
        let Some(first) = part.first() else {
            return Ok(0);
        };
        before = first.seq;
        for row in rows(log, &part, Place::Newest, Which::All, Span::default())? {
            let rev = revisions.entry(row.entry.id().to_owned()).or_insert(0);
            *rev = (*rev).max(row.revision);
        }
        if revisions.len() > offset {
            let mut numbers: Vec<_> = revisions.values().copied().collect();
            let (_, cut, _) = numbers.select_nth_unstable_by(offset, |a, b| b.cmp(a));
            if *cut >= before.saturating_mul(REVISION_STEP) || part.len() < CHUNK {
                return i64::try_from(*cut)
                    .map_err(|_| ActorError::Corrupt("message revision exhausted".into()));
            }
        }
        if part.len() < CHUNK {
            return Ok(0);
        }
    }
}
