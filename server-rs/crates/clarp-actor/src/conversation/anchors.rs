//! The anchors of a turn: the rows the conversation view shows in place of its work.
//!
//! The conversation view only grows: a row that has entered it never leaves it. A reply with
//! words enters once what it is can no longer change: when the next thing the turn does is not
//! work (another reply, or a message of the user's read into the turn), or when the turn ends.
//! Words that work follows were said along the way and never enter, but for one: the first words
//! after a message of the user's was read into the turn answer that message, and enter as they
//! are written, whatever the turn does next. Each anchor keeps where it
//! entered, which is its revision from then on, so a reader that asks what is newer is given it.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use clarp_kernel::agent::AgentEvent;
use clarp_kernel::conversation::{Commentary, Entry};
use clarp_kernel::journal::kind;
use clarp_kernel::turn::TurnEvent;
use clarp_ports::log::{AgentLog, Item, Kinds, Seq};

use super::{CHUNK, ReadAt, conversation_in, corrupt, joined_read};
use crate::ActorError;

/// A row the conversation view shows in place of the work of a turn: an answer to a message of
/// the user's, or, at the turn's end, what stands for the work after its last answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Anchor {
    pub(super) id: String,
    /// How many of the turn's rows the conversation view leaves out for it: those since the
    /// anchor before it.
    pub(super) session_rows: usize,
    /// Where it entered the conversation view: the row or the end that decided it.
    pub(super) entered: Seq,
}

/// The anchors of one turn, as far as it has got.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct TurnAnchors {
    /// Oldest first.
    anchors: Vec<Anchor>,
    /// Which of them the turn's end settled: it carries the turn's last count.
    settled: Option<usize>,
    /// The row that decided a reply was an answer, and that reply: a reader given the row is
    /// given the reply again, now in the conversation view.
    pub(super) decides: HashMap<String, String>,
    /// The rows of the messages read into the turn as it ran, oldest first: steered into it,
    /// or read with its own at its start, and which of the two.
    pub(super) read_rows: Vec<(String, ReadAt)>,
    /// The turn's id as the live view names it: the trace of the message it began for. A
    /// message read into the turn carries it as `read_into` (issue 845).
    pub(super) turn_id: Option<String>,
    pub(super) prompt: Option<(Seq, i64)>,
    pub(super) dashboard_origin: Option<clarp_kernel::turn::Origin>,
    pub(super) joined_prompts: Vec<(Seq, i64)>,
}

/// Look up the actual question. A later handover or front-desk answer
/// cannot make a question from an earlier privacy interval visible.
pub(super) fn original_question(
    log: &dyn AgentLog,
    id: &str,
    before: Seq,
) -> Result<Option<(Seq, i64)>, ActorError> {
    let Some(item) = log
        .find(id)?
        .filter(|item| item.seq < before && item.kind == kind::MESSAGE)
    else {
        return Ok(None);
    };
    let Some(Entry::Message(message)) =
        Entry::from_item(&item).map_err(|why| corrupt(&item, why))?
    else {
        return Ok(None);
    };
    Ok(
        (message.origin.is_users_words() && message.sender.is_none())
            .then_some((item.seq, message.sent_at_ms.unwrap_or(item.ts_ms))),
    )
}

pub(super) fn dashboard_origin(
    m: &clarp_kernel::conversation::Message,
) -> Option<clarp_kernel::turn::Origin> {
    use clarp_kernel::turn::{GOAL_WAKE, Origin, message_automation_kind};
    if m.unminted && m.origin.is_users_words() {
        return None;
    }
    let admit = match &m.origin {
        Origin::Agent { .. } => true, // The Host checks the actual parent.
        _ if m.sender.is_some() => false,
        Origin::Trigger { name } if name == "automation" => {
            message_automation_kind(name, &m.id) == GOAL_WAKE
                || m.id.starts_with("u-schedule-")
                || m.id.starts_with("u-clarp-admin-")
        }
        origin => origin.is_user_send() || matches!(origin, Origin::NativeGoal),
    };
    admit.then(|| m.origin.clone())
}

fn source_position(
    log: &dyn AgentLog,
    item: &Item,
    message: &clarp_kernel::conversation::Message,
) -> Result<Option<(Seq, i64)>, ActorError> {
    if message.origin.is_front_desk() {
        return match clarp_kernel::front_desk::handed_over(&message.id) {
            Some(id) => original_question(log, id, item.seq),
            None => Ok(None),
        };
    }
    Ok(Some((item.seq, message.sent_at_ms.unwrap_or(item.ts_ms))))
}

impl TurnAnchors {
    pub(super) fn of(&self, id: &str) -> Option<&Anchor> {
        self.anchors.iter().find(|anchor| anchor.id == id)
    }

    pub(super) fn settled(&self) -> Option<&Anchor> {
        self.settled.and_then(|at| self.anchors.get(at))
    }
}

/// A reply with words and no calls of its own whose kind the turn has not decided yet.
#[derive(Debug, Clone)]
struct Pending {
    id: String,
    seq: Seq,
    /// The rows since the last anchor, itself included.
    rows: usize,
}

/// A walk over a turn's rows in the log's order, with what it has decided so far. A walk of
/// the running turn is kept, so a read walks only what was written since.
#[derive(Debug, Clone, Default)]
struct Walk {
    /// The newest log item walked.
    after: Seq,
    decided: TurnAnchors,
    seen: HashSet<String>,
    /// The rows since the last anchor.
    rows: usize,
    pending: Option<Pending>,
    /// The newest reply with words since the last anchor.
    words: Option<(Seq, String)>,
    /// The newest row since the last anchor that is conversation by itself: the turn's message
    /// or a note.
    fallback: Option<(Seq, String)>,
    /// The turn's newest row was a call by itself: its id.
    call: Option<String>,
    /// The user's message was read into the turn as it ran, and nothing was said since.
    owes: bool,
    /// The turn is in a helper's chat: a message another agent began it with is conversation
    /// by itself, as the user's is ([`super::in_conversation_view`]).
    helper: bool,
    /// When set, this walk has already read all rows strictly before `settled`, so ended turns
    /// skip redundant `walk.advance` log scans on subsequent reads.
    settled: Option<Seq>,
}

impl Walk {
    /// A walk from the turn's own message, read back from `from` (the turn's end, or the log's
    /// head), and over everything after it up to there.
    fn start(
        log: &dyn AgentLog,
        turn: u64,
        from: Seq,
        helper: bool,
        join_reads: Option<&[Seq]>,
    ) -> Result<(Self, usize), ActorError> {
        let mut found = Vec::new();
        let mut before = from;
        let mut newest = None;
        // Start with a small chunk (most turns have 2-8 rows) and grow up to CHUNK for long
        // turns so cold `/log` pages do not read and decompress 256 rows per turn.
        let mut chunk = 8usize;
        let mut reservation = None;
        'reading: loop {
            let items = log.read_before(before, kind::ROWS, chunk)?;
            let Some(oldest) = items.first() else { break };
            before = oldest.seq;
            for item in items.into_iter().rev() {
                newest.get_or_insert(item.seq);
                let prompt = item.turn == Some(turn) && item.kind == kind::MESSAGE;
                found.push(item);
                if prompt {
                    break 'reading;
                }
            }
            // Only pay for another key lookup if the first batch had no prompt.
            if chunk == 8 && join_reads.is_some() {
                reservation = log
                    .find(&format!("native-goal-{turn}"))?
                    .filter(|item| {
                        item.kind == kind::NATIVE_GOAL_ATTEMPT && item.turn == Some(turn)
                    })
                    .map(|item| item.seq);
            }
            if reservation.is_some_and(|at| before <= at) {
                break;
            }
            chunk = (chunk * 4).min(CHUNK);
        }
        let mut walk = Self {
            helper,
            ..Self::default()
        };
        let mut walked = found.len();
        if let (Some(at), Some(receipts)) = (reservation, join_reads) {
            // A native goal has no MESSAGE. Before its reservation, the only rows that
            // could affect step() were messages read into other turns. Preserve those
            // (including whether a steer made the first words an answer) in log order.
            // The last chunk can overlap the reservation, so don't visit it twice.
            let mut previous = 0;
            for &seq in receipts.iter().take_while(|&&seq| seq < before.min(at)) {
                if let Some(row) = log.read_after(seq, Kinds::only(kind::MESSAGE), 1)?.pop()
                    && row.seq < before.min(at)
                    && row.seq != previous
                {
                    previous = row.seq;
                    walk.step(log, turn, &row)?;
                    walked += 1;
                }
            }
        }
        for item in found.iter().rev() {
            walk.step(log, turn, item)?;
        }
        walk.after = newest.unwrap_or(0);
        Ok((walk, walked))
    }

    /// Walks what was written after where it stands, up to `end` when the turn has ended.
    fn advance(
        &mut self,
        log: &dyn AgentLog,
        turn: u64,
        end: Option<Seq>,
    ) -> Result<usize, ActorError> {
        let mut walked = 0;
        loop {
            let items = log.read_after(self.after, kind::ROWS, CHUNK)?;
            let full = items.len() == CHUNK;
            for item in &items {
                if end.is_some_and(|end| item.seq >= end) {
                    return Ok(walked);
                }
                self.step(log, turn, item)?;
                self.after = item.seq;
                walked += 1;
            }
            if !full {
                return Ok(walked);
            }
        }
    }

    fn step(&mut self, log: &dyn AgentLog, turn: u64, item: &Item) -> Result<(), ActorError> {
        if item.turn != Some(turn) {
            // A message read into the turn: what was said before it answered what came before.
            if read_into(log, item)?
                && let Some(entry) = Entry::from_item(item).map_err(|why| corrupt(item, why))?
            {
                // A join no longer found is taken as a steer: the turn's work splits there, as
                // it did before reads were told apart.
                let join = read_into_turn(log, item)?;
                if join.is_some_and(|(into, _)| into == turn)
                    && let Entry::Message(m) = &entry
                {
                    // An unresolved join cannot authorize its reply.
                    self.decided
                        .joined_prompts
                        .push(source_position(log, item, m)?.unwrap_or_default());
                }
                let at = join.map_or(ReadAt::Steer, |(_, at)| at);
                self.call = None;
                self.decided.read_rows.push((entry.id().to_owned(), at));
                self.decide(log, item.seq, entry.id())?;
                // Also where a front desk handed it over: the user asked, and waits.
                self.owes |= at == ReadAt::Steer
                    && matches!(&entry, Entry::Message(said) if said.origin.is_user_send());
            }
            return Ok(());
        }
        let Some(entry) = Entry::from_item(item).map_err(|why| corrupt(item, why))? else {
            return Ok(());
        };
        if let Entry::Message(message) = &entry
            && self.decided.turn_id.is_none()
        {
            self.decided.prompt = source_position(log, item, message)?;
            self.decided.dashboard_origin = dashboard_origin(message);
            self.decided.turn_id =
                Some(crate::shown_name(message.trace_id.as_deref(), &message.id));
        }
        let id = entry.id();
        if clarp_kernel::artifacts::forms::is_answer_row(id) || !self.seen.insert(id.to_owned()) {
            return Ok(());
        }
        if conversation_in(&entry, None, self.helper) {
            self.call = None;
            if matches!(entry, Entry::Message(_) | Entry::Note(_)) {
                self.fallback = Some((item.seq, id.to_owned()));
            }
            return Ok(());
        }
        self.rows += 1;
        let call = self.call.take();
        match &entry {
            Entry::Reply(said) if !said.text.trim().is_empty() => {
                if std::mem::take(&mut self.owes) {
                    self.pending = None;
                    self.enter(id, (self.rows, item.seq), item.seq);
                    return Ok(());
                }
                if said.tools.is_empty() && !announced(call.as_deref(), &said.id) {
                    // Words after words: those before were an answer.
                    self.decide(log, item.seq, id)?;
                    self.pending = Some(Pending {
                        id: id.to_owned(),
                        seq: item.seq,
                        rows: self.rows,
                    });
                } else {
                    self.pending = None;
                }
                self.words = Some((item.seq, id.to_owned()));
            }
            // Work: what was said before it was said along the way.
            Entry::Reply(said) if !said.tools.is_empty() => self.pending = None,
            Entry::Tool(tool) => {
                self.pending = None;
                if tool.reply.is_none() {
                    self.call = Some(tool.id.clone());
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The row at `at` (`by`) decides that the words waiting for it are an answer, unless work
    /// that writes no row of its own (a plan's update) came between: the actor marked them as
    /// said along the way then, before `at`.
    fn decide(&mut self, log: &dyn AgentLog, at: Seq, by: &str) -> Result<(), ActorError> {
        let Some(pending) = self.pending.take() else {
            return Ok(());
        };
        if log
            .find(&Commentary::id_of(&pending.id))?
            .is_some_and(|mark| mark.kind == kind::COMMENTARY && mark.seq < at)
        {
            return Ok(());
        }
        self.enter(&pending.id, (pending.rows, pending.seq), at);
        self.decided.decides.insert(by.to_owned(), pending.id);
        Ok(())
    }

    /// The reply `id`, the last of `rows` rows since the anchor before it and written at `seq`,
    /// is an answer: it entered the conversation view at `at`.
    fn enter(&mut self, id: &str, (rows, seq): (usize, Seq), at: Seq) {
        self.decided.anchors.push(Anchor {
            id: id.to_owned(),
            session_rows: rows - 1,
            entered: at,
        });
        self.rows -= rows;
        self.words = None;
        if self
            .fallback
            .as_ref()
            .is_some_and(|(before, _)| *before < seq)
        {
            self.fallback = None;
        }
    }

    /// The anchors as they stand. At the turn's end (`end`), what came after its last answer is
    /// settled: its newest words, else its newest note or its message, carries the count.
    fn anchors(&self, end: Option<Seq>) -> TurnAnchors {
        let mut anchors = self.decided.clone();
        let Some(end) = end else {
            return anchors;
        };
        let settled = match (&self.words, &self.fallback) {
            (Some((_, id)), _) => Some((id.clone(), self.rows.saturating_sub(1))),
            (None, Some((_, id))) => Some((id.clone(), self.rows)),
            // Work after the last answer, and nothing said after it: the last answer counts it,
            // so no work of the turn is left out of every count.
            (None, None) if self.rows > 0 => {
                if let Some(at) = anchors.anchors.len().checked_sub(1) {
                    anchors.anchors[at].session_rows += self.rows;
                    anchors.anchors[at].entered = end;
                    anchors.settled = Some(at);
                }
                None
            }
            _ => None,
        };
        if let Some((id, session_rows)) = settled {
            anchors.settled = Some(anchors.anchors.len());
            anchors.anchors.push(Anchor {
                id,
                session_rows,
                entered: end,
            });
        }
        anchors
    }
}

/// Whether these words were written by OpenCode before this change, right after the call they
/// announced: it wrote a step's call (`t-<name>-<call>`) as a row when the call began and the
/// step's words (`r-<name>-<step>`) only when the next step began. Those words went with the
/// call, and are no answer. It now writes them first, with the call, as every other tool does.
fn announced(call: Option<&str>, reply: &str) -> bool {
    let (Some(call), Some(reply)) = (
        call.and_then(|call| call.strip_prefix("t-")),
        reply.strip_prefix("r-"),
    ) else {
        return false;
    };
    reply.rsplit_once('-').is_some_and(|(name, step)| {
        !step.is_empty()
            && step.bytes().all(|byte| byte.is_ascii_digit())
            && call
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with('-'))
    })
}

/// Whether this row of another turn is a message read into a running turn of the agent's own
/// session: a message the agent's conversation fork read is the fork's turn, not a part of it.
fn read_into(log: &dyn AgentLog, item: &Item) -> Result<bool, ActorError> {
    if item.kind != kind::MESSAGE || !joined_read(log, item)? {
        return Ok(false);
    }
    let Some(joined) = item.turn else {
        return Ok(false);
    };
    Ok(log
        .find(&crate::fork::turn_key(joined))?
        .is_none_or(|record| record.kind != kind::FORK))
}

/// The turn a message was read into, when it is one: the one its join named, and whether it
/// was read with that turn's own message at its start or steered in as it ran.
pub(super) fn read_into_turn(
    log: &dyn AgentLog,
    item: &Item,
) -> Result<Option<(u64, ReadAt)>, ActorError> {
    if !read_into(log, item)? {
        return Ok(None);
    }
    let Some(joined) = item.turn else {
        return Ok(None);
    };
    let mut before = item.seq;
    // The join is nearly always among the last few events before the read of it.
    let mut chunk = 8usize;
    loop {
        let events = log.read_before(before, Kinds::only(kind::AGENT_EVENT), chunk)?;
        let Some(oldest) = events.first() else {
            return Ok(None);
        };
        before = oldest.seq;
        chunk = (chunk * 4).min(CHUNK);
        for event in events
            .iter()
            .rev()
            .filter(|event| event.turn == Some(joined))
        {
            match serde_json::from_slice::<AgentEvent>(&event.body)
                .map_err(|why| corrupt(event, why))?
            {
                AgentEvent::Joined { join, .. } => {
                    let at = if join.together {
                        ReadAt::Start
                    } else {
                        ReadAt::Steer
                    };
                    return Ok(Some((join.into.0, at)));
                }
                // Its acceptance comes before any join: there was none.
                AgentEvent::Turn {
                    change: TurnEvent::Accepted { .. },
                    ..
                } => return Ok(None),
                _ => {}
            }
        }
    }
}

/// The anchors of a turn, read from its rows. `end`: where the turn's end is written, once it
/// has ended.
pub(super) fn find_anchors(
    log: &dyn AgentLog,
    turn: u64,
    end: Option<Seq>,
    helper: bool,
) -> Result<TurnAnchors, ActorError> {
    let (walk, _) = Walk::start(log, turn, end.unwrap_or(Seq::MAX), helper, None)?;
    Ok(walk.anchors(end))
}

/// How many turns' walks the actor keeps. Sized well above a `limit=500` conversation page so
/// repeated `/log?view=conversation` reads never thrash settled turns out of the cache.
const KEPT: usize = 2048;

/// The walks of the newest turns, kept by the actor between reads: a read of a running turn
/// walks only what was written since the last one.
#[derive(Default)]
pub(crate) struct AnchorCache {
    /// Each kept walk, by its turn and whether it was read as a helper's chat, with when it
    /// was last read.
    walks: RefCell<HashMap<(u64, bool), (u64, Walk)>>,
    reads: Cell<u64>,
    /// How many log items its walks have read, for a test to see that a read costs what is new.
    walked: Cell<usize>,
}

impl AnchorCache {
    pub(super) fn anchors(
        &self,
        log: &dyn AgentLog,
        turn: u64,
        end: Option<Seq>,
        helper: bool,
        join_reads: Option<&[Seq]>,
    ) -> Result<TurnAnchors, ActorError> {
        let key = (turn, helper);
        let read = self.reads.get() + 1;
        self.reads.set(read);
        let mut walks = self.walks.borrow_mut();
        if !walks.contains_key(&key) {
            let (mut walk, walked) =
                Walk::start(log, turn, end.unwrap_or(Seq::MAX), helper, join_reads)?;
            self.walked.set(self.walked.get() + walked);
            if end.is_some() {
                // `Walk::start` already read every row strictly before `end`; mark settled so
                // ended turns never run a redundant `walk.advance` scan.
                walk.settled = end;
                walk.seen = HashSet::new();
            }
            // The walk read longest ago goes: the running turn is read with every page.
            while walks.len() >= KEPT {
                let Some(oldest) = walks
                    .iter()
                    .min_by_key(|(_, (last, _))| *last)
                    .map(|(key, _)| *key)
                else {
                    break;
                };
                walks.remove(&oldest);
            }
            walks.insert(key, (read, walk));
        }
        let Some((last, walk)) = walks.get_mut(&key) else {
            return Ok(TurnAnchors::default());
        };
        *last = read;
        if end.is_none() || walk.settled != end {
            let walked = walk.advance(log, turn, end)?;
            self.walked.set(self.walked.get() + walked);
            if end.is_some() {
                // An ended turn is walked no further: which rows it has seen no longer matters.
                walk.settled = end;
                walk.seen = HashSet::new();
            }
        }
        Ok(walk.anchors(end))
    }

    #[cfg(test)]
    pub(super) fn walked(&self) -> usize {
        self.walked.get()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
#[path = "anchors_tests.rs"]
mod tests;
