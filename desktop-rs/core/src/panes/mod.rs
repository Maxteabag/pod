//! The pane workspace: a binary split tree per workspace, focus, zoom,
//! spatial navigation and conflict-safe persistence. Port of
//! the C++ client's `PaneTreeModel`.

use std::collections::{BTreeMap, HashSet};
use serde_json::{Map, Value, json};

use crate::chat_key::{ChatKey, Session};
use crate::json::Object;
use crate::org_client::OrgKey;
use crate::tr;

// i18n-screen: window

const MAXIMUM_DEPTH: usize = 8;
const MAXIMUM_PANES: usize = 16;
const MAXIMUM_WORKSPACES: usize = 8;

/// What a pane shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Content {
    /// No chat was chosen for it.
    #[default]
    Empty,
    Chat(ChatKey),
    /// The artifact panel. Its pane takes part in spatial focus, moving,
    /// resizing, zooming and closing like a chat's, leaves the workspace's
    /// chat selected, and is never saved.
    Artifact,
}

impl Content {
    pub fn chat(&self) -> Option<&ChatKey> {
        match self {
            Self::Chat(chat) => Some(chat),
            Self::Empty | Self::Artifact => None,
        }
    }

    /// The agent's chat it shows: empty for a teammate's and for none.
    pub fn session(&self) -> Session {
        self.chat().map(ChatKey::session).unwrap_or_default()
    }

    fn save(&self, leaf: &mut Object) {
        leaf.insert("session".into(), Value::from(""));
        match self {
            Self::Empty => {}
            Self::Chat(chat) => chat.save(leaf),
            Self::Artifact => {
                leaf.insert("artifact".into(), Value::from(true));
            }
        }
    }

    fn saved(leaf: &Value) -> Self {
        ChatKey::saved(leaf).map_or(Self::Empty, Self::Chat)
    }
}

impl From<&ChatKey> for Content {
    fn from(chat: &ChatKey) -> Self {
        Self::Chat(chat.clone())
    }
}

impl From<&Session> for Content {
    fn from(session: &Session) -> Self {
        ChatKey::agent(session).map_or(Self::Empty, Self::Chat)
    }
}

/// One pane and where it is, in fractions of the workspace.
#[derive(Debug, Clone, PartialEq)]
pub struct PaneArea {
    pub id: String,
    pub content: Content,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Not behind another pane's zoom, nor in another workspace.
    pub shown: bool,
}

/// A workspace that is not on screen.
#[derive(Debug, Clone)]
struct Layout {
    root: Node,
    active_pane_id: String,
    zoomed_pane_id: String,
}

mod node;
mod navigation;
mod store;

pub use node::{Node, deserialize};
use node::text;
pub use store::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    TreeChanged,
    ActivePaneChanged,
    WorkspaceSaveWarningChanged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteRequest {
    pub encoded: String,
    pub expected_collection: String,
    pub recovery_id: String,
    pub force: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteResult {
    pub encoded: String,
    pub saved_collection: bool,
    pub conflict: bool,
    pub settings_error: bool,
    /// On a conflict: the newer collection another window saved.
    pub latest: String,
}


#[derive(Debug)]
pub struct PaneTree {
    root: Node,
    active_pane_id: String,
    zoomed_pane_id: String,
    // One transient reader per workspace. Keyboard navigation can move
    // zoom to a chat while the reader that requested it is still open.
    reader_zooms: BTreeMap<String, String>,
    next_id: u64,
    active_workspace: String,
    workspace_states: BTreeMap<String, Layout>,
    workspace_names: BTreeMap<String, String>,
    persistence: bool,
    last_collection: String,
    recovery_id: String,
    save_warning: String,
    /// The newer collection a conflict found, accepted when dismissed.
    conflict_latest: String,
    pending_write: Option<WriteRequest>,
    write_in_flight: bool,
    signals: Vec<Signal>,
}

impl Default for PaneTree {
    fn default() -> Self {
        Self::new()
    }
}

impl PaneTree {
    /// A single empty pane, not persisted.
    pub fn new() -> Self {
        Self {
            root: Node::leaf("pane-1".into(), Content::Empty),
            active_pane_id: "pane-1".into(),
            zoomed_pane_id: String::new(),
            reader_zooms: BTreeMap::new(),
            next_id: 1,
            active_workspace: "workspace-1".into(),
            workspace_states: BTreeMap::new(),
            workspace_names: BTreeMap::from([("workspace-1".into(), "Main".into())]),
            persistence: false,
            last_collection: String::new(),
            recovery_id: uuid::Uuid::new_v4().to_string(),
            save_warning: String::new(),
            conflict_latest: String::new(),
            pending_write: None,
            write_in_flight: false,
            signals: Vec::new(),
        }
    }

    /// Persisted to `store`. `restore` is false for an empty startup.
    pub fn persisted(store: &dyn WorkspaceStore, restore: bool) -> Self {
        let mut tree = Self::new();
        tree.persistence = true;
        tree.last_collection = store.read_collection();
        if restore {
            tree.restore_collection();
        }
        tree
    }

    fn restore_collection(&mut self) {
        let Ok(Value::Object(document)) = serde_json::from_str::<Value>(&self.last_collection) else { return };
        let states = document.get("states").and_then(Value::as_object).cloned().unwrap_or_default();
        let names = document.get("names").and_then(Value::as_object).cloned().unwrap_or_default();
        let active = text(document.get("active"));
        let version = document.get("version").and_then(Value::as_i64).unwrap_or(0);
        if version != 1 || states.is_empty() || states.len() > MAXIMUM_WORKSPACES || !states.contains_key(&active) {
            return;
        }
        let mut all_ids = HashSet::new();
        let mut highest_seen = self.next_id;
        let mut layouts = BTreeMap::new();
        for (key, state) in &states {
            let (mut count, mut highest) = (0, 0);
            let Some(tree) = deserialize(state.get("root").unwrap_or(&Value::Null), 0, &mut count, &mut highest) else {
                return;
            };
            if !names.contains_key(key) {
                return;
            }
            for leaf in tree.leaves() {
                if !all_ids.insert(leaf.id().to_owned()) {
                    return;
                }
            }
            let active_pane_id = text(state.get("activePaneId"));
            if tree.find_leaf(&active_pane_id).is_none() {
                return;
            }
            let mut zoomed_pane_id = text(state.get("zoomedPaneId"));
            if tree.find_leaf(&zoomed_pane_id).is_none() {
                zoomed_pane_id.clear();
            }
            highest_seen = highest_seen.max(highest);
            layouts.insert(key.clone(), Layout { root: tree, active_pane_id, zoomed_pane_id });
        }
        self.next_id = highest_seen;
        self.workspace_states = layouts;
        self.workspace_names = names.iter().map(|(k, v)| (k.clone(), text(Some(v)))).collect();
        self.active_workspace = active;
        let layout = self.workspace_states[&self.active_workspace].clone();
        self.restore_layout(layout);
    }

    // ---- read side -------------------------------------------------------

    pub fn take_signals(&mut self) -> Vec<Signal> {
        std::mem::take(&mut self.signals)
    }
    pub fn root_node(&self) -> Value {
        self.root.serialize()
    }
    pub fn display_root(&self) -> Value {
        match self.root.find(&self.zoomed_pane_id) {
            Some(zoomed) => zoomed.serialize(),
            None => self.root_node(),
        }
    }
    pub fn pane_layout(&self) -> Vec<PaneArea> {
        self.root.find(&self.zoomed_pane_id).unwrap_or(&self.root).panes()
    }
    /// The chats of the panes on screen in the active workspace (the zoomed
    /// pane only when zoomed).
    pub fn visible_chats(&self) -> Vec<&ChatKey> {
        let shown = self.root.find(&self.zoomed_pane_id).unwrap_or(&self.root);
        shown.contents().into_iter().filter_map(|(_, content)| content.chat()).collect()
    }
    /// Those of them that are with agents.
    pub fn visible_sessions(&self) -> Vec<&Session> {
        self.visible_chats()
            .into_iter()
            .filter_map(|chat| match chat {
                ChatKey::Agent(session) => Some(session),
                ChatKey::Teammate { .. } => None,
            })
            .collect()
    }
    /// A pane on screen shows this: a chat, the artifact panel, or nothing.
    pub fn shows(&self, content: &Content) -> bool {
        let shown = self.root.find(&self.zoomed_pane_id).unwrap_or(&self.root);
        shown.contents().into_iter().any(|(_, held)| held == content)
    }
    pub fn split_layout(&self) -> Vec<Object> {
        let (mut panes, mut splits) = (Vec::new(), Vec::new());
        if self.zoomed_pane_id.is_empty() {
            self.root.layout(0.0, 0.0, 1.0, 1.0, &mut panes, &mut splits);
        }
        splits
    }
    pub fn active_pane_id(&self) -> &str {
        &self.active_pane_id
    }
    /// What pane `id` shows; None when there is no such pane.
    pub fn content_in_pane(&self, id: &str) -> Option<&Content> {
        match self.root.find(id) {
            Some(Node::Leaf { content, .. }) => Some(content),
            _ => None,
        }
    }
    pub fn active_content(&self) -> &Content {
        self.content_in_pane(&self.active_pane_id).unwrap_or(&Content::Empty)
    }
    pub fn active_chat(&self) -> Option<&ChatKey> {
        self.active_content().chat()
    }
    /// The active pane's agent chat: empty when it shows anything else.
    pub fn active_session(&self) -> Session {
        self.active_content().session()
    }
    pub fn zoomed_pane_id(&self) -> &str {
        &self.zoomed_pane_id
    }
    pub fn pane_count(&self) -> usize {
        self.root.leaves().len()
    }
    pub fn active_workspace(&self) -> &str {
        &self.active_workspace
    }
    pub fn workspace_save_warning(&self) -> &str {
        &self.save_warning
    }
    pub fn workspaces(&self) -> Vec<Object> {
        self.workspace_names
            .iter()
            .map(|(id, name)| json!({"id": id, "name": name}).as_object().cloned().unwrap_or_default())
            .collect()
    }

    /// Every pane of every workspace, so views can keep hidden workspaces'
    /// panes alive; only the active workspace's panes are `shown`.
    pub fn view_layout(&self) -> Vec<PaneArea> {
        let mut out = self.root.panes();
        for pane in &mut out {
            pane.shown = self.zoomed_pane_id.is_empty() || self.zoomed_pane_id == pane.id;
            if self.zoomed_pane_id == pane.id {
                (pane.x, pane.y, pane.width, pane.height) = (0.0, 0.0, 1.0, 1.0);
            }
        }
        for (key, hidden) in &self.workspace_states {
            if *key != self.active_workspace {
                out.extend(hidden.root.panes().into_iter().map(|pane| PaneArea { shown: false, ..pane }));
            }
        }
        out
    }

    fn layout(&self) -> Layout {
        Layout {
            root: self.root.clone(),
            active_pane_id: self.active_pane_id.clone(),
            zoomed_pane_id: self.zoomed_pane_id.clone(),
        }
    }

    pub fn save_state(&self) -> Object {
        json!({"root": self.root_node(), "activePaneId": self.active_pane_id, "zoomedPaneId": self.zoomed_pane_id})
            .as_object()
            .cloned()
            .unwrap_or_default()
    }

    // ---- signals and persistence ------------------------------------------

    fn emit_tree(&mut self) {
        self.signals.push(Signal::TreeChanged);
        self.persist_workspaces(false);
    }

    fn emit_active(&mut self) {
        self.signals.push(Signal::ActivePaneChanged);
        self.persist_workspaces(false);
    }

    fn persisted_layout(root: &Node, active: &str, zoom: &str) -> Value {
        let clean = root.without_artifact_leaves();
        let active = if clean.find_leaf(active).is_some() {
            active.to_owned()
        } else {
            clean.leaves().first().map(|l| l.id().to_owned()).unwrap_or_default()
        };
        let zoom = if clean.find_leaf(zoom).is_some() { zoom } else { "" };
        json!({"root": clean.serialize(), "activePaneId": active, "zoomedPaneId": zoom})
    }

    fn encoded_collection(&self) -> String {
        let mut states = Map::new();
        // Hidden workspaces keep their reader in memory, even after manual
        // zoom. Apply the same projection to disk as for the active tab.
        for (id, hidden) in &self.workspace_states {
            if id == &self.active_workspace { continue; }
            let zoom = if self.reader_zooms.contains_key(id) { "" } else { &hidden.zoomed_pane_id };
            states.insert(id.clone(), Self::persisted_layout(&hidden.root, &hidden.active_pane_id, zoom));
        }
        let zoom = if self.reader_zooms.contains_key(&self.active_workspace) { "" } else { &self.zoomed_pane_id };
        states.insert(self.active_workspace.clone(), Self::persisted_layout(&self.root, &self.active_pane_id, zoom));
        let names: Map<String, Value> =
            self.workspace_names.iter().map(|(k, v)| (k.clone(), Value::from(v.as_str()))).collect();
        json!({"version": 1, "active": self.active_workspace, "names": names, "states": states}).to_string()
    }

    fn persist_workspaces(&mut self, force: bool) {
        if !self.persistence {
            return;
        }
        self.pending_write = Some(WriteRequest {
            encoded: self.encoded_collection(),
            expected_collection: self.last_collection.clone(),
            recovery_id: self.recovery_id.clone(),
            force,
        });
    }

    /// Dismiss the conflict warning, accepting the newer layout another
    /// window saved as this window's base: nothing is overwritten now, and
    /// this window's next change saves normally instead of conflicting
    /// again. Its own layout stays in recovery.
    pub fn dismiss_workspace_save_warning(&mut self) {
        if self.save_warning.is_empty() {
            return;
        }
        if !self.conflict_latest.is_empty() {
            self.last_collection = std::mem::take(&mut self.conflict_latest);
            let base = self.last_collection.clone();
            if let Some(pending) = self.pending_write.as_mut().filter(|p| !p.force) {
                pending.expected_collection = base;
            }
        }
        self.save_warning.clear();
        self.signals.push(Signal::WorkspaceSaveWarningChanged);
    }

    /// Keep this window's layout even though another window saved newer.
    pub fn save_workspace_layout_instead(&mut self) {
        self.persist_workspaces(true);
    }

    /// The next write to run, one at a time; newer layouts replace a queued
    /// one while a write is in flight.
    pub fn next_write(&mut self) -> Option<WriteRequest> {
        if self.write_in_flight {
            return None;
        }
        let request = self.pending_write.take()?;
        self.write_in_flight = true;
        Some(request)
    }

    pub fn finish_write(&mut self, result: &WriteResult) {
        self.write_in_flight = false;
        if result.saved_collection {
            self.last_collection = result.encoded.clone();
            if let Some(pending) = self.pending_write.as_mut().filter(|p| !p.force) {
                pending.expected_collection = result.encoded.clone();
            }
        }
        if result.conflict {
            self.conflict_latest = result.latest.clone();
        }
        let warning = if result.settings_error {
            // i18n: window banner: the pane layout could not be written to disk
            tr!("Workspace layout could not be saved. Check available storage.")
        } else if result.conflict {
            // i18n: window banner: another Clarp window saved its pane layout later; this window's is kept as a recovery copy
            tr!("Another window saved a newer layout. This window's layout is kept in recovery.")
        } else {
            String::new()
        };
        if warning != self.save_warning {
            self.save_warning = warning;
            self.signals.push(Signal::WorkspaceSaveWarningChanged);
        }
    }

    /// Run every queued write synchronously (no event loop, or shutdown).
    pub fn flush_writes(&mut self, store: &dyn WorkspaceStore) {
        while let Some(request) = self.next_write() {
            let result = store.write(&request);
            self.finish_write(&result);
        }
    }

    // ---- mutations -------------------------------------------------------

    fn next_id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}-{}", self.next_id)
    }

    pub fn load_state(&mut self, state: &Object) -> bool {
        let (mut count, mut highest) = (0, 0);
        let root = state.get("root").unwrap_or(&Value::Null);
        let Some(tree) = deserialize(root, 0, &mut count, &mut highest) else { return false };
        if count == 0 {
            return false;
        }
        let mut ids = HashSet::new();
        fn unique(node: &Node, ids: &mut HashSet<String>) -> bool {
            if !ids.insert(node.id().to_owned()) {
                return false;
            }
            match node {
                Node::Leaf { .. } => true,
                Node::Split { first, second, .. } => unique(first, ids) && unique(second, ids),
            }
        }
        if !unique(&tree, &mut ids) {
            return false;
        }
        let active = text(state.get("activePaneId"));
        if tree.find_leaf(&active).is_none() {
            return false;
        }
        let zoom = text(state.get("zoomedPaneId"));
        if !zoom.is_empty() && tree.find_leaf(&zoom).is_none() {
            return false;
        }
        self.next_id = self.next_id.max(highest);
        self.restore_layout(Layout { root: tree, active_pane_id: active, zoomed_pane_id: zoom });
        true
    }

    fn restore_layout(&mut self, layout: Layout) {
        self.root = layout.root;
        self.active_pane_id = layout.active_pane_id;
        self.zoomed_pane_id = layout.zoomed_pane_id;
        self.emit_tree();
        self.emit_active();
    }

    pub fn create_workspace(&mut self, requested_name: &str) {
        if self.workspace_names.len() >= MAXIMUM_WORKSPACES {
            return;
        }
        self.workspace_states.insert(self.active_workspace.clone(), self.layout());
        let id = format!("workspace-{}", uuid::Uuid::new_v4());
        let pane = self.next_id("pane");
        self.root = Node::leaf(pane.clone(), Content::Empty);
        self.active_pane_id = pane;
        self.zoomed_pane_id.clear();
        self.active_workspace = id.clone();
        let name = requested_name.trim();
        self.workspace_names.insert(id, if name.is_empty() { "Workspace".into() } else { name.chars().take(60).collect() });
        self.emit_tree();
        self.emit_active();
    }

    pub fn switch_workspace(&mut self, id: &str) {
        if id == self.active_workspace || !self.workspace_states.contains_key(id) {
            return;
        }
        self.workspace_states.insert(self.active_workspace.clone(), self.layout());
        let layout = self.workspace_states[id].clone();
        self.active_workspace = id.to_owned();
        self.restore_layout(layout);
    }

    /// Closes workspace `id`; the active one gives way to its neighbour in
    /// the tab bar. The last workspace stays.
    pub fn close_workspace(&mut self, id: &str) {
        if self.workspace_names.len() <= 1 || !self.workspace_names.contains_key(id) {
            return;
        }
        let ids: Vec<String> = self.workspace_names.keys().cloned().collect();
        self.workspace_names.remove(id);
        self.workspace_states.remove(id);
        self.reader_zooms.remove(id);
        if id != self.active_workspace {
            self.emit_tree();
            return;
        }
        let at = ids.iter().position(|w| w == id).unwrap_or(0);
        let next = ids.get(at + 1).or_else(|| at.checked_sub(1).and_then(|i| ids.get(i))).cloned().unwrap_or_default();
        self.active_workspace = next.clone();
        let layout = self.workspace_states.get(&next).cloned().unwrap_or_else(|| {
            // A neighbour without a saved layout (never left) starts empty.
            let pane = self.next_id("pane");
            Layout { root: Node::leaf(pane.clone(), Content::Empty), active_pane_id: pane, zoomed_pane_id: String::new() }
        });
        self.restore_layout(layout);
    }

    pub fn move_active_to_workspace(&mut self, id: &str) {
        if id == self.active_workspace || !self.workspace_states.contains_key(id) {
            return;
        }
        let Some(Node::Leaf { id: pane, content }) = self.root.find(&self.active_pane_id).cloned() else { return };
        if content == Content::Empty {
            return;
        }
        let Layout { root: mut target, active_pane_id: target_active, .. } = self.workspace_states[id].clone();
        if target.leaves().len() >= MAXIMUM_PANES {
            return;
        }
        let split_id = self.next_id("split");
        if !target.split(&target_active, "vertical", Node::leaf(pane.clone(), content), split_id) {
            return;
        }
        if self.pane_count() == 1 {
            let fresh = self.next_id("pane");
            self.root = Node::leaf(fresh.clone(), Content::Empty);
            self.active_pane_id = fresh;
        } else {
            self.root.close(&pane);
            self.active_pane_id = self.root.leaves()[0].id().to_owned();
        }
        self.zoomed_pane_id.clear();
        self.workspace_states.insert(self.active_workspace.clone(), self.layout());
        self.root = target;
        self.active_pane_id = pane;
        self.active_workspace = id.to_owned();
        self.emit_tree();
        self.emit_active();
    }

    /// A paired Host changed its server ID. Rewrite chat references in place,
    /// including hidden workspaces, retaining pane IDs, focus and zoom.
    pub fn remap_peer_sessions(&mut self, old: &str, new: &str) {
        fn rewrite(node: &mut Node, old: &str, new: &str) -> bool {
            match node {
                Node::Leaf { content: Content::Chat(ChatKey::Agent(session)), .. } => {
                    let Some((id, local)) = crate::all_hosts::split(session) else { return false };
                    if id != old { return false; }
                    *session = Session::new(&crate::all_hosts::qualify(new, local));
                    true
                }
                Node::Leaf { .. } => false,
                Node::Split { first, second, .. } => {
                    let left = rewrite(first, old, new);
                    let right = rewrite(second, old, new);
                    left || right
                }
            }
        }

        let active = self.active_session();
        let mut changed = rewrite(&mut self.root, old, new);
        for (id, hidden) in &mut self.workspace_states {
            if *id == self.active_workspace { continue; }
            changed |= rewrite(&mut hidden.root, old, new);
        }
        if changed {
            self.emit_tree();
            if self.active_session() != active {
                self.emit_active();
            }
        }
    }

    /// Empties the panes, also those of hidden workspaces, that show somebody
    /// of an organization the person has left.
    pub fn leave_organizations(&mut self, stays: impl Fn(&OrgKey) -> bool) {
        fn empty(node: &mut Node, stays: &impl Fn(&OrgKey) -> bool) -> bool {
            match node {
                Node::Leaf { content, .. } => {
                    let left = matches!(content, Content::Chat(ChatKey::Teammate { org, .. }) if !stays(org));
                    if left {
                        *content = Content::Empty;
                    }
                    left
                }
                Node::Split { first, second, .. } => {
                    let (left, right) = (empty(first, stays), empty(second, stays));
                    left || right
                }
            }
        }
        let active = self.active_content().clone();
        let mut changed = empty(&mut self.root, &stays);
        for (id, hidden) in &mut self.workspace_states {
            changed |= *id != self.active_workspace && empty(&mut hidden.root, &stays);
        }
        if changed {
            self.emit_tree();
            if *self.active_content() != active {
                self.emit_active();
            }
        }
    }

    /// Shows `chat` in the active pane.
    pub fn set_active_chat(&mut self, chat: impl Into<Content>) {
        let (active, chosen) = (self.active_pane_id.clone(), chat.into());
        match self.root.find_mut(&active) {
            Some(Node::Leaf { content, .. }) if *content != chosen => *content = chosen,
            _ => return,
        }
        self.emit_tree();
        self.emit_active();
    }

    /// Compare never duplicates an already open chat, even behind a zoom.
    /// Keep the layout restorable when another split would exceed its
    /// existing depth or pane limit. In that case the jump is still useful.
    pub fn show_related(&mut self, target: impl Into<Content>, compare: bool) {
        let target = target.into();
        if target == Content::Empty || self.active_is_artifact() { return; }
        let existing = self.root.contents().into_iter().find(|(_, content)| **content == target).map(|(id, _)| id.to_owned());
        if let Some(id) = existing {
            if compare && !self.zoomed_pane_id.is_empty() {
                self.toggle_zoom();
            }
            self.focus_pane(&id);
            return;
        }
        fn depth(node: &Node, id: &str, level: usize) -> Option<usize> {
            match node {
                Node::Leaf { id: leaf, .. } => (leaf == id).then_some(level),
                Node::Split { first, second, .. } => depth(first, id, level + 1)
                    .or_else(|| depth(second, id, level + 1)),
            }
        }
        if compare && self.pane_count() < MAXIMUM_PANES
            && depth(&self.root, &self.active_pane_id, 0).is_some_and(|d| d < MAXIMUM_DEPTH)
        {
            self.split_active("vertical", target);
        } else {
            self.set_active_chat(target);
        }
    }

    /// Opens `chat` in a new pane beside the active one, or what the active
    /// one shows when it is empty.
    pub fn split_active(&mut self, direction: &str, chat: impl Into<Content>) {
        let Some(Node::Leaf { content: active_content, .. }) = self.root.find(&self.active_pane_id).cloned() else { return };
        let pane = self.next_id("pane");
        let chat = chat.into();
        let content = if chat == Content::Empty { active_content } else { chat };
        let direction = if direction == "horizontal" { "horizontal" } else { "vertical" };
        let split_id = self.next_id("split");
        let active = self.active_pane_id.clone();
        if self.root.split(&active, direction, Node::leaf(pane.clone(), content), split_id) {
            self.active_pane_id = pane;
            self.zoomed_pane_id.clear();
            self.emit_tree();
            self.emit_active();
        }
    }

    pub fn close_pane(&mut self, pane_id: &str) {
        if self.pane_count() <= 1 || self.root.find(pane_id).is_none() {
            return;
        }
        let active_closed = self.active_pane_id == pane_id;
        if !self.root.close(pane_id) {
            return;
        }
        if active_closed {
            self.active_pane_id = self.root.leaves().first().map(|l| l.id().to_owned()).unwrap_or_default();
        }
        if self.reader_zooms.get(&self.active_workspace).is_some_and(|id| id == pane_id) {
            self.reader_zooms.remove(&self.active_workspace);
            self.zoomed_pane_id.clear();
        } else if self.zoomed_pane_id == pane_id {
            self.zoomed_pane_id.clear();
        }
        self.emit_tree();
        self.emit_active();
    }

    pub fn focus_pane(&mut self, pane_id: &str) {
        if self.root.find_leaf(pane_id).is_none() {
            return;
        }
        let active_changed = self.active_pane_id != pane_id;
        let zoom_changed = !self.zoomed_pane_id.is_empty() && self.zoomed_pane_id != pane_id;
        if !active_changed && !zoom_changed {
            return;
        }
        self.active_pane_id = pane_id.to_owned();
        if zoom_changed {
            self.zoomed_pane_id = pane_id.to_owned();
            self.emit_tree();
        }
        if active_changed {
            self.emit_active();
        }
    }

    fn move_focus(&mut self, target: String) {
        self.active_pane_id = target.clone();
        if !self.zoomed_pane_id.is_empty() {
            self.zoomed_pane_id = target;
            self.emit_tree();
        }
        self.emit_active();
    }

}

