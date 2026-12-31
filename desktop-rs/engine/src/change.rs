//! What the engine tells a window has changed.

use clarp_core::json::Object;

use crate::notifications::Popup;

/// What a pump changed, for the UI to refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum Change {
    Connection,
    /// A Host stopped or started answering, or its panel's line changed
    /// (`host_down`).
    HostDown,
    /// Original peer URL whose submitted repair has committed.
    PeerRepaired(String),
    ServerInfo,
    /// The saved Hosts changed (`clarp_core::hosts`).
    Hosts,
    Roster,
    /// Archived agents changed.
    Archive,
    /// Agent-to-agent rooms changed (list or unread).
    Rooms,
    Selection,
    /// A conversation's rows or state changed.
    Conversation(String),
    /// A chat's history read began or ended, and nothing a row shows changed.
    HistoryRead(String),
    /// A chat's live items, status line or turn changed.
    Live(String),
    Sending,
    Error,
    /// A preference (mute, theme, …) changed.
    Preferences,
    /// The pane layout, the active pane or the save warning changed.
    Panes,
    /// Tool explanations, the narrator's status, level or switch changed:
    /// transcripts present again.
    Narrator,
    /// Voice clips to play (announced, or recovered for the open chat).
    Clips(Vec<Object>),
    /// Speech should stop (a message was sent).
    Silence,
    /// The Host or token changed: `endpoint()` says where audio goes.
    Endpoint,
    /// Diagnostics, speech to text or the voice providers changed.
    HostStatus,
    HostUpdate,
    /// A chat's composer attachments changed.
    Composer(String),
    /// Something for the user the desktop may pop up (`notifications.rs`).
    Notification(Popup),
    /// A read scoped to the UI chat key, originating Host and matching alerts.
    NotificationRead(String, String, clarp_core::notify_events::ReadTarget),
    /// The Host's notification settings changed (or whether it has them).
    NotificationSettings,
    /// Launch data changed: the model catalog, idle contacts, launch
    /// defaults, paths, past sessions, assignment contacts or the
    /// starting contact.
    Launch,
    /// The Host's contact pool had no one free to start.
    LaunchPoolEmpty,
    /// A create, rename, release or other agent setting succeeded (Qt
    /// `agentMutationSucceeded`), for this session.
    AgentMutated(String),
    /// A new chat appeared on the primary Host. A settings update or a
    /// rename must never claim a first message awaiting chat creation.
    ChatCreated(String),
    /// This chat's turn queue changed (items, paused, loading or error).
    Queue(String),
    /// The UI should offer contact assignment for a chat.
    AssignmentRequested { session: String, automatic: bool },
    /// A contact was assigned to this chat.
    AssignmentSucceeded(String),
    /// Attention items, background jobs, artifacts, their loading, error or
    /// pending actions changed.
    Updates,
    /// The user is somewhere else in an audio artifact (`playback_place`).
    PlaybackProgress,
    /// The background job tracker changed (`agent_processes`).
    Processes,
    /// Tracked intentions, projected activity, filters, or mutation status changed.
    Intentions,
    Modules,
    PulseLab,
    Provider,
    /// Custom Host dashboards, active spec/HTML payload, or action status changed.
    Dashboards,
    /// The profile's plan, heartbeat, prompts, loading or error.
    Profile,
    Voices,
    /// A chat's media list or a cached image changed.
    Media,
    /// An agent's publications (`publications`), their state or a cached
    /// image of theirs changed.
    Publications,
    Orchestrator,
    /// An agent portrait arrived (`avatar_source`).
    Avatars,
    /// Message search's cached chats were read (`search_messages`).
    Search,
    /// The roster became fresh, refreshing or stale (`roster_freshness`).
    RosterFreshness,
    /// A chat's Stop line changed (`stop_notice`).
    Stopped(String),
    /// Loaded skills / active MCP servers changed (`loaded_skills`).
    LoadedSkills,
}
