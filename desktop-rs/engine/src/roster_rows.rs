//! One agent's change without the whole agent list (issue 841). An
//! `agent-roster` event once had the desktop read `/agents/snapshot`, the
//! whole list, for every change of one agent. A Host that lists
//! `roster_fields` (contract 182) puts the fields of the row its change moved
//! in the event (and, for a helper, its maker's): the rows are patched and
//! nothing is read. One that lists `agent_row` (contract 183) answers one row
//! at `GET /agents/{session}`, read for the kinds whose change stays in that
//! row (docs/protocol.md, "One agent's change in its roster event").
//!
//! The snapshot is still read for every other kind, for the reconnect nudge,
//! on a Host without the features, and whenever a patch cannot stand on its
//! own: a row the desktop does not hold, a row put away or taken back, a
//! limited device refused the row, or a snapshot already on its way that may
//! have been made before the change (it is read once more after it lands).
//! Peers are whole engines of their own, so each Host's rows follow its own
//! features; the merged list of all Hosts is rebuilt from theirs.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use clarp_core::json::{self, Object};
use clarp_core::protocol::Agent;
use clarp_core::roster::RowChange;
use serde_json::Value;

use crate::{Change, Engine};

pub(crate) const FIELDS_FEATURE: &str = "roster_fields";
pub(crate) const ROW_FEATURE: &str = "agent_row";

/// The kinds whose events carry `fields` on a Host with `roster_fields`
/// (`availability`: why the agent cannot answer now, #918).
const CARRIED: [&str; 6] = ["helper-state", "mute-changed", "chat_view", "agent-transit", clarp_core::availability::ROSTER_KIND, clarp_core::proactive::ROSTER_KIND];
/// The kinds whose change stays in the agent's own row: with `agent_row`,
/// that row is read. `coordination-changed` is one only with a `session`
/// (without, the Host's own value changed), and `agent-transit` only
/// without `fields` (its end changed the backend, the model and what
/// follows from them).
const ONE_ROW: [&str; 3] = ["portrait-selected", "agent-moved", "stale-work"];

const TAG: &str = "agent-row:";

#[derive(Default)]
pub(crate) struct RosterRows {
    /// `roster_fields` was in the last `/server-info`.
    pub fields: bool,
    /// `agent_row` was in it, and this device may read a row.
    pub row: bool,
    /// At most one outstanding read per session on this Host.
    in_flight: HashMap<String, Reading>,
    next_request: u64,
    /// A narrower event may cross a list already prepared by the Host.
    /// These sets apply only to requests that predate the event.
    pub(super) masked_snapshot: HashSet<String>,
    pub(super) masked_archive: HashSet<String>,
    pub(super) updated_during_archive: HashSet<String>,
    archive_reads: HashSet<String>,
    pub(super) withheld: HashSet<String>,
    pub(super) awaiting_endpoint: bool,
}

#[derive(Default)]
struct Reading {
    request: u64,
    owner: Option<(String, String)>,
    // A complete field patch needs no extra GET. Only its last value for
    // each key matters when the delayed row arrives.
    updates: Object,
    state_at: Option<i64>,
    again: bool,
    superseded: bool,
    narrowed: bool,
}

impl Reading {
    fn start(agent: Option<&Agent>) -> Self {
        Self {
            owner: agent.map(|a| (a.agent_id.clone(), a.conversation_id.clone())),
            ..Self::default()
        }
    }

    fn matches(&self, held: &Agent, object: &Object) -> bool {
        self.owner.as_ref().is_some_and(|(agent, chat)| {
            let value = |key: &str| object.get(key).and_then(Value::as_str).unwrap_or_default();
            !agent.is_empty() && agent == &held.agent_id && chat == &held.conversation_id
                && held.session == value("session")
                && agent.as_str() == value("agent_id") && chat.as_str() == value("conversation_id")
        })
    }
}

impl RosterRows {
    /// An accepted snapshot supersedes outstanding reads of listed rows.
    /// Keep the tags reserved until those replies have drained.
    pub(crate) fn snapshot_received(&mut self, roster: &clarp_core::roster::Roster, includes_archive: bool) {
        for (session, read) in &mut self.in_flight {
            if includes_archive || roster.find(session).is_some() {
                read.superseded = true;
                read.again = false;
            }
        }
    }

    pub(super) fn covered(&mut self, session: &str) {
        if !self.archive_reads.contains(session)
            && let Some(read) = self.in_flight.get_mut(session)
        {
            read.superseded = true;
            read.again = false;
        }
    }

    pub(super) fn archive_started(&mut self) {
        self.masked_archive.clear();
        self.updated_during_archive.clear();
        self.archive_reads.clear();
    }

    /// The snapshot that was already on the wire cannot put words back
    /// after an event narrowed the reader's view. Mask before saving, too.
    pub(super) fn scoped_snapshot<'a>(&self, reply: &'a Object, archive: bool) -> Cow<'a, Object> {
        let masked = if archive { &self.masked_archive } else { &self.masked_snapshot };
        if masked.is_empty() {
            return Cow::Borrowed(reply);
        }
        let mut scoped = reply.clone();
        if let Some(rows) = scoped.get_mut("agents").and_then(Value::as_array_mut) {
            for row in rows.iter_mut().filter_map(Value::as_object_mut) {
                if row.get("session").and_then(Value::as_str).is_some_and(|s| masked.contains(s)) {
                    row.extend(hidden_words());
                }
            }
        }
        Cow::Owned(scoped)
    }

    pub(super) fn activity(&mut self, session: &str, agent: Option<&Agent>, event: &Object) {
        if let Some(read) = self.in_flight.get_mut(session)
            && let Some(agent) = agent
            && clarp_core::stall::reported(event)
        {
            // An explicit clear is just as important as a new stall.
            read.updates.insert("stalled_since".into(), serde_json::json!(agent.stalled_since));
            read.updates.insert("stalled_action".into(), serde_json::json!(agent.stalled_action));
        }
    }
}

fn hidden_words() -> Object {
    Object::from_iter([
        ("words_withheld".into(), Value::Bool(true)),
        ("branch_from".into(), Value::Null),
        ("last_message".into(), Value::Null),
        ("last_message_preview".into(), Value::Null),
        ("last_completed_message".into(), Value::Null),
        ("status_text".into(), Value::Null),
        ("working_with".into(), Value::Null),
        ("cwd".into(), Value::Null),
        ("model_label".into(), Value::Null),
        ("schedules".into(), Value::Null),
        ("mcp_servers".into(), Value::Null),
        ("transit".into(), Value::Null),
    ])
}

impl RosterRows {
    fn take<'a>(&mut self, suffix: &'a str) -> Option<(&'a str, Reading)> {
        let (number, session) = suffix.split_once(':')?;
        if number.parse::<u64>().ok()? != self.in_flight.get(session)?.request {
            return None;
        }
        Some((session, self.in_flight.remove(session)?))
    }
}

/// What an `agent-roster` event asks of this desktop.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Step {
    /// Patch `session`'s row with `fields`, and the maker's with its own.
    Patch { session: String, fields: Object, parent: Option<(String, Object)> },
    /// Read `session`'s row.
    Row(String),
    /// Read the whole list.
    Snapshot,
}

/// What the event asks, by its kind and what the Host offers.
pub(crate) fn step(event: &Object, fields: bool, row: bool) -> Step {
    let kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
    let session = event.get("session").and_then(Value::as_str).unwrap_or("");
    if kind.is_empty() || session.is_empty() {
        return Step::Snapshot;
    }
    if fields
        && CARRIED.contains(&kind)
        && let Some(changed) = event.get("fields").and_then(Value::as_object)
    {
        let parent = event.get("parent").and_then(Value::as_object).and_then(|parent| {
            let maker = parent.get("session").and_then(Value::as_str).unwrap_or("");
            let changed = parent.get("fields").and_then(Value::as_object)?;
            (!maker.is_empty()).then(|| (maker.to_owned(), changed.clone()))
        });
        return Step::Patch { session: session.to_owned(), fields: changed.clone(), parent };
    }
    if row && (ONE_ROW.contains(&kind) || kind == "coordination-changed" || kind == "agent-transit") {
        return Step::Row(session.to_owned());
    }
    Step::Snapshot
}

fn has(info: &Object, name: &str) -> bool {
    info.get("capabilities")
        .and_then(|c| c.get("features"))
        .and_then(Value::as_array)
        .is_some_and(|features| features.iter().any(|f| f.as_str() == Some(name)))
}

impl Engine {
    /// Discard old startup data immediately. The disk writer acquired
    /// its reservation before being queued, so it cannot republish after
    /// this point. Repeated masked events don't keep touching the disk.
    fn withhold_cached_words(&mut self, session: &str) {
        if self.roster_rows.withheld.contains(session) {
            return;
        }
        self.roster_rows.withheld.insert(session.to_owned());
        self.transcript_scope.withhold_preview(session);
        if let Some(cache) = &self.transcript_cache {
            // A paired Host can be primary (URL key) or a peer (stable
            // server key). Retire this chat under both, and no other chat.
            let mut keys = HashSet::from([self.cache_key.clone(), self.base_url.clone()]);
            keys.extend(self.known_server_ids().into_iter().map(|id| format!("clarp-server:{id}")));
            for key in keys.into_iter().filter(|s| !s.is_empty()) {
                cache.remove_roster(&key);
                cache.remove(&key, session);
            }
        }
        self.roster_saved = false;
        self.cache_saved_version.remove(session);
        self.cache_save_due.remove(session);
    }

    /// Only an authoritative row can re-enable transcript caching.
    pub(super) fn cache_visibility(&mut self, row: &Object) {
        let Some(session) = row.get("session").and_then(Value::as_str).filter(|s| !s.is_empty()) else { return };
        if json::boolean(row, "words_withheld") {
            if let Some(read) = self.roster_rows.in_flight.get_mut(session) {
                read.narrowed = true;
            }
            self.withhold_cached_words(session);
        } else {
            self.roster_rows.withheld.remove(session);
        }
    }

    pub(super) fn list_visibility(&mut self, object: &Object) {
        if let Some(rows) = object.get("agents").and_then(Value::as_array) {
            for row in rows.iter().filter_map(Value::as_object) {
                self.cache_visibility(row);
            }
        }
    }

    /// `/server-info` answered: which of the two this Host offers.
    pub(crate) fn roster_rows_server_info(&mut self, info: &Object) {
        self.roster_rows.fields = has(info, FIELDS_FEATURE);
        self.roster_rows.row = has(info, ROW_FEATURE);
    }

    /// A new connection: the features are read again, and no row is on its way.
    pub(crate) fn reset_roster_rows(&mut self) {
        self.roster_rows = RosterRows {
            next_request: self.roster_rows.next_request,
            ..RosterRows::default()
        };
    }

    fn row_owner(&self, session: &str) -> Option<&str> {
        self.roster
            .find(session)
            .or_else(|| self.archived.find(session))
            .map(|row| row.agent_id.as_str())
            .filter(|id| !id.is_empty())
    }

    /// An `agent-roster` event.
    pub(crate) fn roster_event(&mut self, event: &Object) {
        self.invalidate_notification_route(event);
        if let Some(session) = event.get("session").and_then(Value::as_str)
            && !self.accepts_row_event(session, event)
        {
            return;
        }
        self.chat_view_roster(event);
        if event.get("kind").and_then(Value::as_str) == Some("preview") {
            // A hidden chat's preview can arrive before the snapshot that
            // replaces its owner. Never put the new conversation ID on the
            // old row, even briefly: it would authenticate the wrong log.
            let Some(session) = event
                .get("session")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return;
            };
            let id = event.get("agent_id").and_then(Value::as_str);
            if (event.contains_key("agent_id") || self.accepts_cursor_events())
                && !id.is_some_and(|id| self.row_owner(session) == Some(id))
            {
                self.request_snapshot();
                return;
            }
            // The chat list's row only (viewport.rs): never history, and a
            // snapshot on its way keeps what is newer by revision and time.
            self.preview_event(event);
            if let Some(fields) = event.get("fields").and_then(Value::as_object) {
                self.merge_roster_cursor(event, event, fields);
            }
            return;
        }
        if self.viewport_snapshot_covers(event) {
            // The snapshot this stream's opening asked for is on its way.
            return;
        }
        self.viewport_resync(event);
        let step = step(event, self.roster_rows.fields, self.roster_rows.row);
        if step != Step::Snapshot && self.snapshot_in_flight {
            // The list on its way may have been made before this change.
            self.snapshot_dirty = true;
        }
        match step {
            Step::Snapshot => self.request_snapshot(),
            Step::Row(session) => self.read_row(&session),
            Step::Patch { session, fields, parent } => {
                let conflicts = |key: &str, id: Option<&Value>| {
                    id.is_some_and(|id| self.row_owner(key) != id.as_str())
                };
                if conflicts(&session, event.get("agent_id"))
                    || parent.as_ref().is_some_and(|(maker, _)| {
                        conflicts(maker, event.get("parent").and_then(|p| p.get("agent_id")))
                    })
                {
                    self.request_snapshot();
                    return;
                }
                self.patch_one(&session, fields, event, event);
                if let Some((maker, fields)) = parent
                    && let Some(owner) = event.get("parent").and_then(Value::as_object)
                    && self.accepts_row_event(&maker, owner)
                {
                    self.patch_one(&maker, fields, event, owner);
                }
            }
        }
    }

    /// A helper and its maker have their own owner and visibility. Check
    /// each envelope before changing a preview, badge or detail setting.
    pub(super) fn accepts_row_event(&mut self, session: &str, event: &Object) -> bool {
        if session.is_empty() {
            return true;
        }
        if let Some(id) = event.get("agent_id").and_then(Value::as_str).filter(|id| !id.is_empty())
            && self.roster.find(session).or_else(|| self.archived.find(session))
                .is_some_and(|a| !a.agent_id.is_empty() && a.agent_id != id)
        {
            self.request_snapshot();
            return false;
        }
        if json::boolean(event, "words_withheld") {
            self.withhold_cached_words(session);
            if let Some(read) = self.roster_rows.in_flight.get_mut(session) {
                read.narrowed = true;
            }
            self.narrow_lists(session);
            let words = hidden_words();
            if self.mutate_roster(|r| r.patch_row(session, &words)) == RowChange::NotHeld {
                self.archived.patch_row(session, &words);
                if self.archived.take_changed() {
                    self.changes.push(Change::Archive);
                }
            }
        }
        if self.archived_loading && self.archived.find(session).is_some() {
            self.roster_rows.updated_during_archive.insert(session.to_owned());
        }
        true
    }

    fn narrow_lists(&mut self, session: &str) {
        if self.snapshot_in_flight {
            self.roster_rows.masked_snapshot.insert(session.to_owned());
        }
        if self.archived_loading {
            self.roster_rows.masked_archive.insert(session.to_owned());
        }
    }

    /// Patches one row: in the list of agents, else among those put away.
    fn patch_one(&mut self, session: &str, fields: Object, event: &Object, owner: &Object) {
        let held = self.roster.find(session).or_else(|| self.archived.find(session));
        let state_at = held.map(|a| a.latest_state_timestamp);
        let mut change = self.mutate_roster(|r| r.patch_row(session, &fields));
        if change == RowChange::NotHeld {
            change = self.archived.patch_row(session, &fields);
            if self.archived.take_changed() {
                self.changes.push(Change::Archive);
            }
        }
        match change {
            RowChange::Applied => {
                self.merge_roster_cursor(event, owner, &fields);
                let transit = fields.contains_key("transit");
                if let Some(read) = self.roster_rows.in_flight.get_mut(session)
                    && !read.superseded && !read.again
                {
                    if fields.contains_key("latest_state") || fields.contains_key("status_text") {
                        read.state_at = state_at;
                    }
                    read.updates.extend(fields);
                }
                self.row_changed(session, transit);
            }
            RowChange::NotHeld => self.read_row(session),
            RowChange::Moved => self.request_snapshot(),
        }
    }

    /// Reads one row, or the whole list where the Host answers no row.
    pub(crate) fn read_row(&mut self, session: &str) {
        if !self.roster_rows.row {
            self.request_snapshot();
            return;
        }
        if self.archived_loading {
            self.roster_rows.updated_during_archive.insert(session.to_owned());
            self.roster_rows.archive_reads.insert(session.to_owned());
        }
        if let Some(read) = self.roster_rows.in_flight.get_mut(session) {
            read.again = true;
            return;
        }
        let held = self.roster.find(session).or_else(|| self.archived.find(session));
        // Preserve the request number across reconnects. A late reply for
        // this session must never consume its replacement's pending read.
        let next = self.roster_rows.next_request.wrapping_add(1);
        self.roster_rows.next_request = next;
        let mut read = Reading::start(held);
        read.request = next;
        self.roster_rows.in_flight.insert(session.to_owned(), read);
        let path = format!("/agents/{}", clarp_core::endpoint::percent_encode_segment(session));
        self.api.get(&format!("{TAG}{next}:{session}"), &path, &[]);
    }

    /// A read row landed (`GET /agents/{session}`); true when the tag was one.
    pub(crate) fn roster_rows_json(&mut self, tag: &str, object: &Object) -> bool {
        let Some(suffix) = tag.strip_prefix(TAG) else { return false };
        let Some((session, mut read)) = self.roster_rows.take(suffix) else {
            // From before a reconnect.
            return true;
        };
        if read.superseded {
            // Only an invalidation after the covering snapshot matters.
            if read.again {
                self.read_row(session);
            }
            return true;
        }
        let held = self.roster.find(session).or_else(|| self.archived.find(session));
        let Some(held) = held.filter(|a| read.matches(a, object)) else {
            self.request_snapshot();
            return true;
        };
        let withheld = json::boolean(object, "words_withheld");
        if (read.again || read.narrowed) && !withheld {
            // An invalidation without fields or a visibility change makes
            // the earlier response unsafe to show even for one frame.
            self.read_row(session);
            return true;
        }
        if let Some(ts) = read.state_at {
            if held.latest_state_timestamp > ts {
                // A turn event arrived after the helper's summary.
                read.updates.remove("latest_state");
                read.updates.remove("status_text");
            } else if json::integer(object, "latest_state_ts") > ts
                && ["latest_state", "status_text"].iter().any(|k| {
                    read.updates.get(*k).is_some_and(|value| object.get(*k) != Some(value))
                })
            {
                // The summary has no turn timestamp. The GET may have
                // captured a newer turn either before or after the change.
                if !withheld {
                    self.read_row(session);
                    return true;
                }
                read.again = true;
            }
        }
        if withheld {
            self.narrow_lists(session);
        }
        self.cache_visibility(object);
        let mut change = self.mutate_roster(|r| r.replace_row_with_updates(object, &read.updates));
        if change == RowChange::NotHeld {
            change = self.archived.replace_row_with_updates(object, &read.updates);
            if self.archived.take_changed() {
                self.changes.push(Change::Archive);
            }
        }
        match change {
            RowChange::Applied => {
                self.merge_chat_cursor(object);
                self.row_changed(session, true);
                if read.again {
                    self.read_row(session);
                }
            }
            // An agent this desktop never heard of, or one put away or taken
            // back: the list and its counts changed.
            RowChange::NotHeld | RowChange::Moved => self.request_snapshot(),
        }
        true
    }

    /// A row read failed; true when the tag was one. A session the Host
    /// lost (404), a device refused rows (403) or any other failure: the
    /// whole list tells.
    pub(crate) fn roster_rows_failure(&mut self, tag: &str, status: u16) -> bool {
        let Some(suffix) = tag.strip_prefix(TAG) else { return false };
        let Some((_, read)) = self.roster_rows.take(suffix) else { return true };
        if read.superseded && !read.again {
            return true;
        }
        if status == 403 {
            // A limited device reads the snapshot (docs/protocol.md).
            self.roster_rows.row = false;
        }
        self.request_snapshot();
        true
    }

    /// What follows a row's change that a whole list would also do for it:
    /// its chat catches up with the Host's head, coordination rows are read
    /// again where its setting changed, and a move of backend is shown.
    fn row_changed(&mut self, session: &str, transit: bool) {
        self.restore_cursor_badge(session);
        let behind = match (self.roster.find(session), self.conversations.get(session)) {
            (Some(agent), Some(conversation)) => {
                let other = !conversation.conversation_id().is_empty()
                    && (!agent.conversation_id.is_empty() || self.has_chat_cursors())
                    && conversation.conversation_id() != agent.conversation_id;
                Some(other).filter(|other| *other || conversation.latest_revision() < agent.head_revision)
            }
            _ => None,
        };
        match behind {
            Some(true) => self.request_tail(session, false),
            Some(false) => self.request_delta(session),
            None => {}
        }
        self.coordination_reloads();
        if transit {
            self.transit_snapshot();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(value: Value) -> Object {
        value.as_object().cloned().expect("an object")
    }

    #[test]
    fn a_carried_kind_with_fields_is_patched_with_its_makers_fields() {
        let helper = event(json!({"type": "agent-roster", "kind": "helper-state", "session": "h", "agent_id": "h1",
            "fields": {"helper_state": "reported", "archived_at": null},
            "parent": {"session": "p", "agent_id": "p1", "fields": {"running_children": 0, "status_text": null}}}));
        let Step::Patch { session, fields, parent } = step(&helper, true, true) else { panic!("not a patch") };
        assert_eq!(session, "h");
        assert_eq!(fields.get("helper_state"), Some(&json!("reported")));
        let (maker, changed) = parent.expect("the maker's fields");
        assert_eq!(maker, "p");
        assert_eq!(changed.get("running_children"), Some(&json!(0)));
        let muted = event(json!({"kind": "mute-changed", "session": "a", "fields": {"muted": true}}));
        assert!(matches!(step(&muted, true, false), Step::Patch { parent: None, .. }));
        let proactive = event(json!({"type": "agent-roster", "kind": "proactive", "session": "a", "agent_id": "a1",
            "fields": {"second_thought": "on", "lingering": "default", "proactive_eligible": true}}));
        assert!(matches!(step(&proactive, true, false), Step::Patch { parent: None, .. }), "an agent's proactive choice patches its row");
    }

    #[test]
    fn without_the_feature_or_its_fields_the_list_is_read() {
        let muted = event(json!({"kind": "mute-changed", "session": "a", "fields": {"muted": true}}));
        assert_eq!(step(&muted, false, false), Step::Snapshot, "an older Host");
        let bare = event(json!({"kind": "mute-changed", "session": "a"}));
        assert_eq!(step(&bare, true, true), Step::Snapshot, "an agent the Host no longer has");
    }

    #[test]
    fn a_change_that_stays_in_one_row_reads_that_row() {
        for kind in ["portrait-selected", "agent-moved", "stale-work", "coordination-changed"] {
            let e = event(json!({"kind": kind, "session": "a"}));
            assert_eq!(step(&e, true, true), Step::Row("a".into()), "{kind}");
            assert_eq!(step(&e, true, false), Step::Snapshot, "{kind} without agent_row");
        }
        let ended = event(json!({"kind": "agent-transit", "session": "a"}));
        assert_eq!(step(&ended, true, true), Step::Row("a".into()), "a move of backend that ended");
        let begun = event(json!({"kind": "agent-transit", "session": "a", "fields": {"transit": {"phase": "starting"}}}));
        assert!(matches!(step(&begun, true, true), Step::Patch { .. }), "one that begins carries its row's transit");
    }

    #[test]
    fn the_nudge_and_kinds_that_reach_other_rows_read_the_list() {
        assert_eq!(step(&event(json!({"type": "agent-roster"})), true, true), Step::Snapshot, "the reconnect nudge");
        for kind in ["created", "forked", "relaunched", "deleted", "archive-changed", "agent-renamed", "contact-assigned",
                     "voice-changed", "voice-profile", "backend-quota", "persona-updated", "janitor-changed", "updated"] {
            assert_eq!(step(&event(json!({"kind": kind, "session": "a"})), true, true), Step::Snapshot, "{kind}");
        }
        let host_wide = event(json!({"kind": "coordination-changed", "coordination_visibility": "show"}));
        assert_eq!(step(&host_wide, true, true), Step::Snapshot, "the Host's own coordination value");
    }
}

#[cfg(test)]
mod overlap;

#[cfg(test)]
mod boundaries;
