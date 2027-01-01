//! The Clarp desktop's behaviour without a UI toolkit (ported from the Qt
//! bridge's `AppController`): one Host connection, the roster, the open
//! conversations, the selection and the commands a window issues.
//!
//! Threading: the engine lives on the UI thread. Network replies, event
//! stream signals, timers and keyring lookups arrive on other threads as
//! messages; each one calls the UI's `wake`, and the UI then calls
//! [`Engine::pump`] on its own thread, which applies them and returns what
//! changed. No toolkit type crosses into the engine.

/// A method about one chat: a chat on a peer Host (`@<server_id>/<session>`,
/// `clarp_core::all_hosts`) is that Host's engine's to answer, under its own
/// session; one whose Host is not read (any more) gets the default.
macro_rules! on_peer {
    ($self:ident . $route:ident ($($arg:expr),*), |$engine:ident, $local:ident| $body:expr) => {
        if let Some(peer) = $self.$route($($arg),*) {
            #[allow(clippy::unit_arg)]
            return peer.map(|($engine, $local)| $body).unwrap_or_default();
        }
    };
}

mod avatars;
mod branches;
mod peers;
pub mod blocks;
mod composer;
mod managed_edge;
mod send_feedback;
mod prefetch;
mod connection;
mod chat_view;
pub mod chat_history;
mod coordination;
mod dashboards;
pub mod lanes;
mod form_events;
mod voice;
mod narrator;
mod outage;
mod host_status;
mod host_update;
pub mod host_down;
mod intentions;
mod recent;
pub mod recordings;
pub mod module_catalogue;
pub use clarp_net::{modules, pulse_lab as pulse_lab_api};
pub mod pulse_lab;
pub mod provider;
pub mod lifecycle;
pub mod live;
mod loaded_skills;
mod queue;
mod send_while_working;
mod janitor_defaults;
mod proactive;
mod stop;
mod stories;
mod backend_sign_in;
mod accounts_page;
pub use accounts_page::AccountsPage;
mod turn_retry;
mod notifications;
pub use {backend_sign_in::SignInState, host_update::HostUpdateState, notifications::{ClickState, Popup}, recordings::Recordings, turn_retry::RetryState};
pub use {artifact_summary::{Hydration, EVENT_ITEM_BYTES}, avatars::PortraitFiles, form_events::{FormEventStore, FormEvents}, native_ui::{NativeCanvas, NativeCommand}, pump::agent_name, render_spec::{FormState, FormView}, voice::{DictationAgent, MediaPairing}};
pub mod search;
mod panels;
pub mod profile;
mod pump;
pub mod publications;
pub mod roster_freshness;
mod roster_rows;
pub mod transit;
mod updates;
pub use updates::{MediaCard, StatusTone, TranscriptImageReply, TranscriptImageRequest};
mod viewport;
mod artifact_summary;
mod native_ui;
mod render_spec;
pub mod workspace;
mod conversations;
mod transcript_scope;
mod replies;
mod sse;
mod state;
mod sync;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use clarp_core::conversation::Conversation;
use clarp_core::features::DesktopFeatureRegistry;
use clarp_core::json::Object;
use clarp_core::roster::Roster;
use clarp_core::settings::{Settings, normalized_base_url};
use clarp_core::transcript_cache::CacheWriter;
use clarp_net::{ApiClient, ApiReply, ReplyScope, SseClient, SseSignal};
use serde_json::Value;

/// A send not confirmed by `/log` within this window is marked failed.
pub const DELIVERY_TIMEOUT: Duration = Duration::from_millis(20_000);
/// Set once this desktop has played an agent's clip: speech is set up here,
/// so a later "not spoken" failure is worth saying.
pub const SPEECH_HEARD: &str = "audio/speechHeard";
/// Snapshots are coalesced to at most one per interval.
pub const SNAPSHOT_MIN_INTERVAL: Duration = Duration::from_millis(700);
/// Host feature advertising `GET /agents/snapshot?include_archived=false` and `GET /agents/archived`.
const SNAPSHOT_WITHOUT_ARCHIVED_FEATURE: &str = "snapshot_without_archived";
const SNAPSHOT_PATH: &str = "/agents/snapshot";
const SNAPSHOT_ACTIVE_ONLY_PATH: &str = "/agents/snapshot?include_archived=false";
/// Page size for lazy `GET /agents/archived` reads.
const ARCHIVED_PAGE_LIMIT: usize = 100;
/// Maximum number of inactive (not shown in any open pane) full conversations
/// retained in memory; older inactive chats are evicted and re-hydrate cleanly
/// from the transcript cache or Host when revisited.
pub const MAX_INACTIVE_CONVERSATIONS: usize = 12;
/// Tighter inactive conversation cap applied when the window is hidden or
/// occluded to release heap memory while idle.
const HIDDEN_INACTIVE_CONVERSATIONS: usize = 4;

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

enum Message {
    Reply(ReplyScope, ApiReply),
    Edge(managed_edge::Update),
    Provider(provider::Update),
    Sse(u64, u64, SseSignal),
    Credential { base: String, token: String, generation: u64 },
    SnapshotDue(u64),
    PortraitRetry(String),
    /// The back-off after a failed snapshot is over (its token).
    SnapshotRetryDue(u64),
    RoomsDue(u64),
    DeliveryDue { session: String, client_id: String, token: u64 },
    DraftsDue(u64),
    PanesWritten(clarp_core::panes::WriteResult),
    Narrator(narrator::NarratorTimer),
    ControlStored,
    CredentialStored { base: String, generation: u64, result: Result<(), String> },
    CredentialRemoved { base: String, generation: u64, result: Result<(), String> },
    /// Look again for a created session the roster did not show yet.
    CreatedAgentDue(String),
    UpdatesDue,
    /// One Updates list's trailing reload is due.
    UpdatesFeedDue(updates::Feed),
    /// Coalesced SSE refresh for `/intentions` is due.
    IntentionsDue,
    /// A tool's sign-in is due to be read again.
    SignInReadDue(String),
    AccountPoll(String),
    /// Portraits rounded and written (or not) off the UI thread.
    PortraitsCached(Vec<avatars::Cached>),
    /// A chat's transcript is due to be cached.
    CacheSaveDue { session: String, token: Arc<CacheWriter> },
    Prefetched(String, u64, Option<Box<clarp_core::conversation::Conversation>>),
    ExpirePrefetch(String, u64),
    /// Every cached chat, read for message search off the UI thread.
    SearchCache { read: Arc<str>, chats: search::CachedChats },
    /// A form's queued events are due to be sent.
    FormEventsDue { key: String, token: u64 },
    /// A saved Host's device token, looked up for reading it as a peer.
    PeerCredential { base: String, token: String, generation: u64 },
    /// Peers that could not be reached are tried again.
    PeersDue(u64),
    /// The quiet time after the Host stopped answering is over (its epoch).
    OutageGraceDue(u64),
    /// `/server-info` is asked again after a failure on the way (its try).
    ServerInfoRetryDue(u64),
    HostUpdatePollDue(std::time::Instant),
    /// A chat's `/log` is read again after a failure on the way (its token).
    LogRetryDue { session: String, token: u64 },
    /// A catch-up round's `/live` is read again (the round's generation).
    LiveRetryDue { session: String, generation: u64 },
    ChatReadRetryDue(String),
    NotificationFeaturesDue(u64),
    /// A Host out of reach is probed again (`host_down`).
    HostProbeDue { url: String, generation: u64 },
    HostProbed { url: String, generation: u64, probe: clarp_net::probe::Probe },
    /// `Back online` has shown long enough.
    HostBackOnlineDue { url: String, generation: u64 },
}

pub struct Config {
    pub base_url: String,
    /// Empty: look the device credential up in the keyring, then fall back
    /// to the local admin token for a loopback Host.
    pub token: String,
    pub settings: Settings,
    /// Where the pane layout is saved; None keeps it in memory.
    pub workspace_store: Option<std::path::PathBuf>,
    /// Device tokens may be read from and kept in the Secret Service.
    pub keyring: bool,
    /// Where chats are cached between runs; None keeps nothing.
    pub transcript_cache: Option<std::path::PathBuf>,
    /// Where HTML forms' events wait for the Host; None logs none.
    pub form_events: Option<std::path::PathBuf>,
}

impl Config {
    /// From the environment, like the desktop: `CLARP_BASE_URL`,
    /// `CLARP_TOKEN`, else the saved Host and a keyring lookup.
    pub fn from_env(settings: Settings) -> Self {
        let saved = settings.string("connection/baseUrl", clarp_core::settings::DEFAULT_BASE_URL);
        let base_url = normalized_base_url(&std::env::var("CLARP_BASE_URL").unwrap_or(saved));
        let token = std::env::var("CLARP_TOKEN").unwrap_or_default();
        let keyring = std::env::var("CLARP_KEYRING").map_or(true, |v| v != "off");
        Self { base_url, token, settings, workspace_store: workspace::default_store_path(), keyring, transcript_cache: default_transcript_cache(), form_events: form_events::default_root() }
    }
}

/// `CLARP_TRANSCRIPT_CACHE` (`off` for none), else the user's cache dir.
fn default_transcript_cache() -> Option<std::path::PathBuf> {
    match std::env::var("CLARP_TRANSCRIPT_CACHE") {
        Ok(value) if value == "off" => None,
        Ok(value) if !value.is_empty() => Some(value.into()),
        _ => clarp_core::dirs::cache_home().map(|cache| cache.join("clarp").join("transcripts")),
    }
}

/// A chat's cache write waits this long after its last write.
pub const TRANSCRIPT_SAVE_COOLDOWN: Duration = Duration::from_secs(2);

pub(crate) struct CachedPresentation {
    conv_version: u64,
    activity_mode: i32,
    show_when_ready: bool,
    visit_started: chrono::DateTime<chrono::Utc>,
    expanded: HashSet<String>,
    observed_live: HashSet<String>,
    explaining: bool,
    narrator_revision: u64,
    lang: &'static str,
    hide: HashSet<String>,
    strip: HashSet<String>,
    pub(crate) rows: Vec<Arc<clarp_core::presentation::PresentedRow>>,
}

impl CachedPresentation {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        conv_version: u64,
        settings: &clarp_core::presentation::Settings,
        explaining: bool,
        narrator_revision: u64,
        lang: &'static str,
        hide: &HashSet<String>,
        strip: &HashSet<String>,
        rows: Vec<Arc<clarp_core::presentation::PresentedRow>>,
    ) -> Self {
        Self {
            conv_version,
            activity_mode: settings.activity_mode,
            show_when_ready: settings.show_when_ready,
            visit_started: settings.visit_started,
            expanded: settings.expanded.clone(),
            observed_live: settings.observed_live.clone(),
            explaining,
            narrator_revision,
            lang,
            hide: hide.clone(),
            strip: strip.clone(),
            rows,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn matches(
        &self,
        conv_version: u64,
        settings: &clarp_core::presentation::Settings,
        explaining: bool,
        narrator_revision: u64,
        lang: &'static str,
        hide: &HashSet<String>,
        strip: &HashSet<String>,
    ) -> bool {
        self.conv_version == conv_version
            && self.activity_mode == settings.activity_mode
            && self.show_when_ready == settings.show_when_ready
            && self.visit_started == settings.visit_started
            && self.explaining == explaining
            && self.narrator_revision == narrator_revision
            && self.lang == lang
            && self.expanded == settings.expanded
            && self.observed_live == settings.observed_live
            && self.hide == *hide
            && self.strip == *strip
    }
}

pub(crate) struct PendingSend {
    pub(crate) client_id: String,
    pub(crate) body: Value,
    pub(crate) dictation: Option<voice::DictationRecipient>,
}

struct SendOwner {
    session: String,
    unanswered: u32,
    latest: u64,
}

pub struct Engine {
    base_url: String,
    token: String,
    settings: Settings,
    runtime: Arc<EngineRuntime>,
    sender: Sender<Message>,
    receiver: Receiver<Message>,
    wake: Arc<dyn Fn() + Send + Sync>,
    api: ApiClient,
    sse: SseClient,
    changes: Vec<Change>,

    connected: bool,
    connecting: bool,
    connection_state: String,
    /// Bumped each time this Host's connection turns live: media that failed
    /// while it was out of reach is asked for again after it.
    live_epoch: u64,
    error: String,
    error_is_transport: bool,
    /// The Host out of reach for a moment (`outage.rs`).
    outage: outage::OutageState,
    server_name: String,
    server_version: String,
    server_contract: Option<u32>,
    decision_snooze_offered: bool,
    chunked_uploads: bool,
    uploads_library: bool,
    playback_places: updates::playback_progress::Places,
    upload_image_offered: bool,
    server_info_loaded: bool,
    control_offered: bool,
    control_v2: bool,
    control_revision: u64,
    server_info_release: String,
    host_update: HostUpdateState,
    host_modules: clarp_core::modules::HostModuleManifest,
    features: DesktopFeatureRegistry,

    roster: Roster,
    archived: Roster,
    /// Host supports `?include_archived=false` on `/agents/snapshot` and lazy `GET /agents/archived`.
    snapshot_without_archived: bool,
    /// True once a real `200 OK` snapshot from this Host has been applied.
    snapshot_applied: bool,
    /// Count of `/agents/snapshot` refreshes satisfied by HTTP 304 Not Modified.
    snapshot_not_modified_count: u64,
    stall_feature_offered: bool,
    availability_feature_offered: bool,
    /// Total archived agents reported by active-only snapshots / `/agents/archived`.
    archived_count: Option<usize>,
    /// True while the user has an Archived view open (triggers lazy refresh when dirty).
    archived_open: bool,
    archived_loaded: bool,
    archived_loading: bool,
    archived_dirty: bool,
    archived_generation: u64,
    archived_next_cursor: Option<String>,
    rooms: Vec<Value>,
    rooms_in_flight: bool,
    rooms_dirty: bool,
    /// The Host answered 404 to `/agent-conversations`: it has no pair rooms,
    /// so it is not asked again until the desktop connects anew.
    rooms_unsupported: bool,
    rooms_refresh: u64,
    selected: String,
    waiting_for_session_choice: bool,
    conversations: HashMap<String, Conversation>,
    /// Visited sessions ordered oldest (front) to most recently accessed (back)
    /// for bounding inactive conversation memory.
    conversation_lru: VecDeque<String>,
    muted: bool,
    presentation: clarp_core::presentation::Settings,
    presentation_cache: HashMap<String, CachedPresentation>,
    roster_loaded: bool,
    roster_saved: bool,

    snapshot_generation: u64,
    snapshot_in_flight: bool,
    snapshot_dirty: bool,
    snapshot_scheduled: bool,
    snapshot_last: Option<Instant>,
    /// A retry after a failed snapshot is waiting: its token (0: none).
    /// While it waits, roster events only mark the roster dirty.
    snapshot_retry: u64,
    snapshot_retry_counter: u64,
    snapshot_timeout: Duration,
    freshness: roster_freshness::Freshness,
    log_in_flight: HashSet<String>,
    /// Chats shown from their cached copy: once caught up, the Host's tail
    /// checks their order (`Conversation::adopt_tail_order`).
    order_check: HashSet<String>,
    // Last request number before each cached visit. A response that was
    // already on the wire cannot make that visit ready to acknowledge.
    catching_up: HashMap<String, u64>,
    pending_log_mode: HashMap<String, String>,
    coordination: coordination::Coordination,
    lanes: lanes::Lanes,
    transits: transit::Transits,
    chat_view: chat_view::ChatView,
    branches: branches::Branches,
    history: chat_history::History,
    /// One agent's change patched or read alone (issue 841).
    roster_rows: roster_rows::RosterRows,
    transcript_cache: Option<clarp_core::transcript_cache::TranscriptCache>,
    transcript_scope: transcript_scope::TranscriptScope,
    /// A timer belongs to one sign-in, including its ordinary reconnects.
    cache_save_token: Option<Arc<CacheWriter>>,
    /// Chats with a cache write scheduled, when each was last written, and the
    /// durable conversation version last queued for persistence.
    cache_save_due: HashSet<String>,
    cache_saved_at: HashMap<String, Instant>,
    cache_saved_version: HashMap<String, u64>,
    prefetch: prefetch::Prefetch,
    feedback: HashMap<String, send_feedback::Feedback>,
    deliveries: HashMap<String, (String, u64)>,
    /// The chat each /send in flight belongs to and how many POSTs for that
    /// client id are still unanswered. Outlives the delivery timer: a late
    /// answer still belongs to the chat that sent it, never the selection.
    send_owners: HashMap<String, SendOwner>,
    edge: managed_edge::Edge,
    /// Active POST /send per session (at most one in flight per session so
    /// back-to-back sends reach the Host and confirm in FIFO send order).
    send_in_flight: HashMap<String, String>,
    /// Queued POST /send payloads waiting for a session's active POST to settle.
    pending_sends: HashMap<String, VecDeque<PendingSend>>,
    delivery_counter: u64,
    sending: bool,
    /// In-flight `/message-tool-details` requests: tag → (session, message).
    tool_detail_requests: HashMap<String, (String, String)>,
    /// Drafts not yet written to settings (see `composer.rs`).
    pending_drafts: HashMap<String, String>,
    draft_flush_token: u64,
    draft_flush_scheduled: bool,
    draft_flush_deadline: Option<std::time::Instant>,
    /// Single-entry cache of `(base_url, session, draft_key)` to skip repeated SHA-256 while typing.
    last_draft_key: Option<(String, String, String)>,
    /// In-flight `/upload`s: tag → the pending attachment.
    pending_uploads: HashMap<String, Object>,
    panes: workspace::Panes,
    /// The restored layout's active chat, opened once the roster has it.
    restored_session: String,
    restored_from_cache: bool,
    host_status: host_status::HostStatus,
    loaded_skills: loaded_skills::LoadedSkillsState,
    keyring: bool,
    has_stored_credential: bool,
    // The one-shot peer lookup can arrive even after removal or re-pairing.
    // Keep the normalized address so only fresh primary results refill it.
    credential_removals: HashMap<String, connection::Removal>,
    /// Optional requests whose failure was already logged once.
    quiet_failures: HashSet<String>,
    stops: stop::Stops,
    retries: turn_retry::Retries,
    sign_ins: backend_sign_in::SignIns,
    accounts_page: AccountsPage,
    notifications: notifications::Notifications,
    /// Chats whose "not spoken" banner showed since their voice last worked:
    /// it shows once per chat, not after every reply.
    voice_errors_shown: HashSet<String>,
    /// The request whose failure the error shows (empty for other errors).
    error_source: String,
    narrator: std::cell::RefCell<clarp_core::narrator::Narrator>,

    // lifecycle
    launch: lifecycle::Launch,
    queue: queue::TurnQueue,
    send_while_working: send_while_working::SendWhileWorking,
    proactive: proactive::Proactive,

    // panels
    updates: updates::Updates,
    // Connection-owned requests survive an artifact-only scope reset.
    transcript_images: std::collections::HashMap<String, Option<updates::ImageResult>>,
    media_identity: u64,
    stories: stories::Stories,
    artifact_summary: artifact_summary::ArtifactSummary,
    native_canvas: Option<NativeCanvas>,
    render_specs: render_spec::RenderSpecs,
    intentions: intentions::Intentions,
    recordings: Recordings,
    module_catalogue: module_catalogue::Modules,
    pulse_lab: pulse_lab::PulseLab,
    provider: provider::ProviderState,
    dashboards: dashboards::Dashboards,
    profile: profile::Profile,
    publications: publications::Publications,
    avatars: avatars::Avatars,
    /// Hosts that do not answer, per Host (`host_down`).
    host_down: host_down::HostDown,
    live: live::Live,
    form_events: FormEventStore,
    form_events_supported: bool,
    form_event_token: u64,
    /// The Host's `server_id` from `/server-info`.
    server_id: String,
    search: search::SearchState,
    /// The other paired Hosts read while "Chats from all paired Hosts" is
    /// on (`peers.rs`); never on a peer itself.
    peers: peers::Peers,
    /// This engine reads a peer Host for the primary one: it never picks a
    /// chat by itself and keeps no settings of its own.
    peer: bool,
    repair_identity: Option<String>,
    /// What the transcript cache files this Host's chats under: its URL,
    /// or for a peer whose server id is known, that id.
    cache_key: String,
}

// A repaired peer can still be saving a token when it becomes the primary.
// Keep storage ordering with the runtime shared by all of this window's Hosts.
pub(crate) struct EngineRuntime {
    runtime: tokio::runtime::Runtime,
    credential_tasks: std::sync::Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
}

impl std::ops::Deref for EngineRuntime {
    type Target = tokio::runtime::Runtime;

    fn deref(&self) -> &Self::Target {
        &self.runtime
    }
}

impl Engine {
    /// `wake` is called from any thread whenever there is something to
    /// [`pump`](Self::pump); it must only schedule the pump on the UI thread.
    pub fn new(config: Config, wake: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("clarp-engine")
            .enable_all()
            .build()
            .map_err(|e| format!("cannot start the network runtime: {e}"))?;
        let runtime = EngineRuntime { runtime, credential_tasks: Default::default() };
        let engine = Self::build(config, Arc::new(runtime), Arc::new(wake));
        Ok(engine)
    }

    /// An engine on `runtime`, waking the UI with `wake` (a peer shares the
    /// primary's).
    pub(crate) fn build(config: Config, runtime: Arc<EngineRuntime>, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (sender, receiver) = channel();
        let post = |sender: Sender<Message>, wake: Arc<dyn Fn() + Send + Sync>| {
            move |message: Message| {
                if sender.send(message).is_ok() {
                    wake();
                }
            }
        };
        let reply_post = post(sender.clone(), wake.clone());
        let api = ApiClient::new_scoped(runtime.handle().clone(), move |scope, reply| {
            reply_post(Message::Reply(scope, reply))
        });
        let sse_post = post(sender.clone(), wake.clone());
        // Stream events already advanced their cursor at enqueue time.
        // A reconnect with the same credentials must still consume them.
        let endpoint = api.clone();
        let sse = SseClient::new(runtime.handle().clone(), clarp_core::endpoint::SseTiming::default(), move |signal| {
            sse_post(Message::Sse(endpoint.media_generation(), endpoint.scope(), signal))
        });
        let muted = config.settings.boolean("audio/muted", true);
        let workspace_store = config.workspace_store.clone();
        let keyring = config.keyring;
        let narrator = narrator::new(&config.settings);
        let tools_visible = config.settings.boolean("conversation/toolsVisible", false);
        let presentation = clarp_core::presentation::Settings {
            show_when_ready: config.settings.boolean("conversation/showWhenReady", false),
            activity_mode: config
                .settings
                .integer("conversation/activityDisplayMode", i64::from(tools_visible))
                .clamp(0, i64::from(clarp_core::presentation::HIDE_WHEN_DONE)) as i32,
            ..clarp_core::presentation::Settings::default()
        };
        // lifecycle
        let launch = lifecycle::Launch::new(&config.settings);
        let stories = stories::Stories::for_settings_path(config.settings.path());
        let mut roster = Roster::default();
        roster.suppress_ops();
        let mut archived = Roster::archived();
        archived.suppress_ops();
        let mut engine = Self {
            cache_key: normalized_base_url(&config.base_url),
            peers: Default::default(),
            peer: false,
            repair_identity: None,
            base_url: normalized_base_url(&config.base_url),
            token: config.token,
            settings: config.settings,
            runtime,
            sender,
            receiver,
            wake,
            api,
            sse,
            changes: Vec::new(),
            connected: false,
            connecting: false,
            connection_state: "offline".into(),
            live_epoch: 0,
            error: String::new(),
            error_is_transport: false,
            outage: Default::default(),
            server_name: String::new(),
            server_version: String::new(),
            server_contract: None,
            decision_snooze_offered: false,
            chunked_uploads: false,
            uploads_library: false,
            playback_places: Default::default(),
            upload_image_offered: false,
            server_info_loaded: false,
            control_offered: false,
            control_v2: false,
            control_revision: 0,
            server_info_release: String::new(),
            host_update: HostUpdateState::default(),
            host_modules: clarp_core::modules::HostModuleManifest::default(),
            features: DesktopFeatureRegistry::from_catalog(),
            roster,
            archived,
            snapshot_without_archived: false,
            snapshot_applied: false,
            snapshot_not_modified_count: 0,
            stall_feature_offered: false,
            availability_feature_offered: false,
            archived_count: None,
            archived_open: false,
            archived_loaded: false,
            archived_loading: false,
            archived_dirty: false,
            archived_generation: 0,
            archived_next_cursor: None,
            rooms: Vec::new(),
            rooms_in_flight: false,
            rooms_dirty: false,
            rooms_unsupported: false,
            rooms_refresh: 0,
            selected: String::new(),
            waiting_for_session_choice: false,
            conversations: HashMap::new(),
            conversation_lru: VecDeque::new(),
            muted,
            presentation,
            presentation_cache: HashMap::new(),
            roster_loaded: false,
            roster_saved: false,
            snapshot_generation: 0,
            snapshot_in_flight: false,
            snapshot_dirty: false,
            snapshot_scheduled: false,
            snapshot_last: None,
            snapshot_retry: 0,
            snapshot_retry_counter: 0,
            snapshot_timeout: roster_freshness::snapshot_timeout(),
            freshness: Default::default(),
            log_in_flight: HashSet::new(),
            order_check: HashSet::new(),
            catching_up: HashMap::new(),
            pending_log_mode: HashMap::new(),
            coordination: coordination::Coordination::default(),
            lanes: lanes::Lanes::default(),
            transits: transit::Transits::default(),
            chat_view: chat_view::ChatView::default(),
            branches: branches::Branches::default(),
            history: chat_history::History::default(),
            roster_rows: roster_rows::RosterRows::default(),
            transcript_cache: config.transcript_cache.clone().map(clarp_core::transcript_cache::TranscriptCache::new),
            transcript_scope: Default::default(),
            cache_save_token: None,
            cache_save_due: HashSet::new(),
            cache_saved_at: HashMap::new(),
            cache_saved_version: HashMap::new(),
            tool_detail_requests: HashMap::new(),
            pending_drafts: HashMap::new(),
            draft_flush_token: 0,
            draft_flush_scheduled: false,
            draft_flush_deadline: None,
            last_draft_key: None,
            pending_uploads: HashMap::new(),
            restored_session: String::new(),
            restored_from_cache: false,
            host_status: host_status::HostStatus::default(),
            loaded_skills: loaded_skills::LoadedSkillsState::default(),
            keyring,
            has_stored_credential: false,
            credential_removals: HashMap::new(),
            quiet_failures: HashSet::new(),
            stops: stop::Stops::default(),
            retries: turn_retry::Retries::default(),
            sign_ins: backend_sign_in::SignIns::default(),
            accounts_page: Default::default(),
            notifications: notifications::Notifications::default(),
            voice_errors_shown: HashSet::new(),
            error_source: String::new(),
            narrator,
            panes: workspace::Panes::new(workspace_store),
            prefetch: prefetch::Prefetch::default(),
            feedback: HashMap::new(),
            deliveries: HashMap::new(),
            send_owners: HashMap::new(),
            edge: Default::default(),
            send_in_flight: HashMap::new(),
            pending_sends: HashMap::new(),
            delivery_counter: 0,
            sending: false,
            launch,
            queue: queue::TurnQueue::default(),
            send_while_working: send_while_working::SendWhileWorking::default(),
            proactive: proactive::Proactive::default(),
            updates: Default::default(),
            transcript_images: Default::default(),
            media_identity: 0,
            stories,
            artifact_summary: Default::default(),
            native_canvas: None,
            render_specs: Default::default(),
            intentions: Default::default(),
            recordings: Default::default(),
            module_catalogue: Default::default(),
            pulse_lab: Default::default(),
            provider: Default::default(),
            dashboards: Default::default(),
            profile: Default::default(),
            publications: Default::default(),
            avatars: Default::default(),
            host_down: Default::default(),
            live: Default::default(),
            form_events: form_events::store(config.form_events.clone()),
            form_events_supported: false,
            form_event_token: 0,
            server_id: String::new(),
            search: Default::default(),
        };
        engine.reconcile_features();
        engine
    }

    pub(crate) fn after(&self, delay: Duration, message: Message) {
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        self.runtime.spawn(async move {
            tokio::time::sleep(delay).await;
            if sender.send(message).is_ok() {
                wake();
            }
        });
    }
}
