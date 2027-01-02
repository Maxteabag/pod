//! Message search in the switcher (Ctrl+Shift+F, or the rail's magnifier; Ctrl+K
//! lists no messages). Each row is its chat, who said it, when, and the
//! words around the match; choosing one opens the chat, loads the page
//! holding the message if it is not loaded yet, brings it into view and
//! marks it.
//!
//! A Host that searches messages itself (`message_search`) is asked, a
//! moment after the typing stops, for every chat it holds, newest first;
//! with chats from all paired Hosts, every Host that can is asked and the
//! hits merge. "Load more" pages back. Until the Hosts answer, and on a
//! Host without the feature, the search runs over what this computer holds
//! (loaded and cached chats), best and newest first.
//!
//! The page is the field, its tabs (All, Chats, Messages, each with its
//! count) and the results; it says "No results" when nothing matches and
//! "Still indexing…" while a Host reads older history, nothing more.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use clarp_core::chat_key::ChatKey;
use clarp_core::chat_key::Session;
use clarp_core::message_search::{Segment, Source};
use clarp_engine::{Change, Engine};
use clarp_engine::search::SearchResults;
use slint::Model;

use crate::people_view::find as people_find;
use crate::switcher::Item;
use crate::{App, pump_now};

/// Rows message search lists.
pub const LIMIT: usize = 50;
/// The row that loads the open chat's older messages, to search them too.
pub const LOAD_OLDER: &str = "search-load-older";
/// The search page's field (made where it is drawn, in the language in use).
pub fn placeholder() -> String {
    // i18n: search page (Ctrl+Shift+F), placeholder of the search field (a verb: type here to search)
    clarp_core::tr!("search.title" => "Search")
}

/// What the page says when nothing matches.
pub fn no_results() -> String {
    // i18n: search page and find bar, the line shown when no message or chat matches the words
    clarp_core::tr!("search.no_results" => "No results")
}
/// Ctrl+K, finding nothing, points to message search from this many characters typed.
pub const HINT_FROM: usize = 3;
/// The row that asks the Hosts for older matches.
pub const LOAD_MORE: &str = "search-load-more";
/// What it says while the Hosts are asked.
pub fn searching() -> String {
    // i18n: search page, the line shown while the computers are asked for the words typed
    clarp_core::tr!("search.searching" => "Searching…")
}

/// While a Host still reads older history into its index.
pub fn indexing() -> String {
    // i18n: search page, quiet note under the results while the computer still indexes older messages (some are not found yet)
    clarp_core::tr!("search.indexing" => "Still indexing…")
}
/// The Hosts are asked this long after the last key typed.
pub const DEBOUNCE: Duration = Duration::from_millis(250);
/// The search page's tabs: All, Chats, Messages.
pub const TABS: usize = 3;
/// All shows this many chats; a row then opens the Chats tab.
pub const ALL_CHATS: usize = 3;
/// That row.
pub const SEE_ALL_CHATS: &str = "search-see-all-chats";

/// What a tab of the search page counts, for its label (switcher.slint
/// words it: "All 3", "Messages 20+").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub all: usize,
    pub chats: usize,
    pub messages: usize,
    /// The Hosts have more pages of messages.
    pub more: bool,
}

/// The rows of tab `tab` (0 All, 1 Chats, 2 Messages) and what each counts.
pub fn tabbed(tab: usize, chats: Vec<Item>, messages: Vec<Item>) -> (Vec<Item>, Counts) {
    let found = messages.iter().filter(|i| i.kind == crate::switcher::Kind::Message).count();
    let more = messages.iter().any(|i| i.target == LOAD_MORE);
    let labels = Counts { all: chats.len() + found, chats: chats.len(), messages: found, more };
    let items = match tab {
        1 => chats,
        2 => messages,
        _ => {
            let total = chats.len();
            let mut items: Vec<Item> = chats.into_iter().take(ALL_CHATS).collect();
            if total > ALL_CHATS {
                // i18n: search page, All tab: the row under the first chats that opens the Chats tab; {n} is how many chats match
                items.push(command(SEE_ALL_CHATS, clarp_core::tr!("search.see_all_chats" => "See all {n} chat" | "See all {n} chats" % total)));
            }
            items.extend(messages);
            items
        }
    };
    (items, labels)
}

/// A row of the search page that does something rather than open a hit.
fn command(target: &str, label: String) -> Item {
    Item {
        kind: crate::switcher::Kind::Command,
        target: target.to_owned(),
        label,
        detail: String::new(),
        key: String::new(),
        group: "message",
        description: String::new(),
        aliases: &[],
        value: String::new(),
        entry: "",
    }
}

/// When a row was said that stands under all others.
const LAST: i64 = i64::MIN;

const SEPARATOR: char = '\u{1f}';

/// A single callback target for a message in a specific chat.
pub(crate) fn message_target(session: &str, id: &str) -> String {
    format!("{session}{SEPARATOR}{id}")
}

/// Escapes Markdown's punctuation so a snippet shows as typed.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\`*_{}[]()<>#+-.!|~".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// The words around a match as Markdown, what matches in bold.
pub(crate) fn marked(snippet: &[Segment]) -> String {
    snippet.iter().map(|s| if s.mark { format!("**{}**", escape(&s.text)) } else { escape(&s.text) }).collect()
}

/// The results of `query` as switcher rows (their detail is the snippet,
/// as Markdown with the matches in bold), each with when it was said.
pub fn items(engine: &mut Engine, query: &str, limit: usize) -> (Vec<(i64, Item)>, SearchResults) {
    let results = engine.search_messages(query, limit);
    let now = chrono::Local::now();
    let items = results
        .hits
        .iter()
        .map(|hit| {
            let snippet = marked(&hit.snippet);
            let when = clarp_core::time_format::chat_stamp(hit.epoch_ms, &now);
            let who = who(&hit.role);
            // i18n: search page, a found message's line: marks a message found only in this computer's saved copy of the chat (adjective)
            let cached = if hit.source == Source::Cache { format!(", {}", clarp_core::tr!("search.hit_cached" => "cached")) } else { String::new() };
            (hit.epoch_ms, Item::message(message_target(&hit.session, &hit.id), format!("{}, {who}, {when}{cached}", engine.chat_name(&hit.session)), snippet))
        })
        .collect();
    let mut items: Vec<(i64, Item)> = items;
    // The open chat holds older messages than this computer loaded: one
    // row loads them, and the search runs again over them.
    let selected = engine.selected_session().to_owned();
    let more = engine.conversation(&selected).is_some_and(|c| c.has_more());
    if !query.trim().is_empty() && more {
        let loading = engine.log_pending(&selected);
        let name = engine.chat_name(&selected);
        let label = if loading {
            // i18n: search page, row while the open chat's older messages load (to search them too); {} is the chat's name
            clarp_core::tr!("search.loading_older_of" => "Loading older messages of {}…", name)
        } else {
            // i18n: search page, row (an action) that loads the open chat's older messages to search them too; {} is the chat's name
            clarp_core::tr!("search.load_older_of" => "Load older messages of {}", name)
        };
        items.push((LAST, command(LOAD_OLDER, label)));
    }
    (items, results)
}

/// The older-messages row was chosen: the open chat's page before is fetched
/// and the switcher stays open, searching again as it arrives.
pub fn load_older(app: &Rc<App>) {
    let selected = app.engine.borrow().selected_session().to_owned();
    app.engine.borrow_mut().load_older(&selected);
    pump_now(app);
}

/// What the page says under its rows when only this computer's chats
/// are searched: nothing, unless their cache could not be read.
pub fn note(results: &SearchResults) -> String {
    if results.cache_error.is_empty() {
        return String::new();
    }
    // i18n: search page, note under the results when this computer's saved chats could not be read; {} is the system's reason
    clarp_core::tr!("search.cache_unreadable" => "Cached chats could not be read: {}", results.cache_error)
}

thread_local! {
    /// The words the Hosts were last asked (or are about to be).
    static ASKED: RefCell<String> = const { RefCell::new(String::new()) };
    static ASK_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

/// The switcher opened: the next words are asked afresh.
pub fn forget_asked() {
    people_find::forget_asked();
    ASKED.with(|a| a.borrow_mut().clear());
    ASK_TIMER.with(|t| t.borrow_mut().take());
}

/// Asks the organizations and the Hosts for `query` once the typing pauses
/// (`DEBOUNCE`); empty words clear their results at once. Nothing on Hosts
/// without the feature.
pub fn ask(app: &App, query: &str) {
    people_find::ask(app, query, true);
    if !app.engine.borrow().host_search_offered() {
        return;
    }
    let query = query.trim().to_owned();
    if ASKED.with(|a| *a.borrow() == query) {
        return;
    }
    ASKED.with(|a| *a.borrow_mut() = query.clone());
    if query.is_empty() {
        ASK_TIMER.with(|t| t.borrow_mut().take());
        app.engine.borrow_mut().search_host("", &Session::new(""));
        return;
    }
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::SingleShot, DEBOUNCE, move || {
        let Some(app) = crate::app() else { return };
        // Still the words in the field: ask.
        if ASKED.with(|a| *a.borrow() == query) {
            app.engine.borrow_mut().search_host(&query, &Session::new(""));
            pump_now(&app);
        }
    });
    ASK_TIMER.with(|t| *t.borrow_mut() = Some(timer));
}

/// "Load more" was chosen: the next page from every Host that has one;
/// the switcher stays open.
pub fn load_more(app: &Rc<App>) {
    app.engine.borrow_mut().search_host_more();
    if let Some(window) = crate::window() {
        people_find::load_more(app, &window);
    }
    pump_now(app);
}

/// What message search lists, says, and says when it finds nothing.
pub struct Found {
    pub items: Vec<Item>,
    pub note: String,
    pub empty: String,
}

/// Who wrote a found message, as its line says it.
fn who(role: &str) -> String {
    if role == "user" {
        // i18n: search page, a found message's line: written by the user (pronoun, "you" as in "you wrote it")
        clarp_core::tr!("search.hit_you" => "you")
    } else {
        // i18n: search page, a found message's line: written by the agent (noun)
        clarp_core::tr!("search.hit_agent" => "agent")
    }
}

/// What agents' chats have, and whether there is more of it: None for no
/// more, else whether that is on its way.
struct Hosts {
    rows: Vec<(i64, Item)>,
    more: Option<bool>,
    note: String,
    searching: bool,
}

/// Message search's rows for `query`, from agents' and teammates' chats.
pub fn found(app: &App, query: &str) -> Found {
    let hosts = hosts(&mut app.engine.borrow_mut(), query);
    let people = people_find::messages(app, query);
    let mut items = newest_first(hosts.rows, people.rows);
    let loading = hosts.more == Some(true) || people.searching && !items.is_empty();
    if hosts.more.is_some() || people.more {
        let label = if loading {
            // i18n: search page, last row while older matches from every chat load
            clarp_core::tr!("search.loading_more" => "Loading more messages…")
        } else {
            // i18n: search page, last row (an action): loads older matches from every chat
            clarp_core::tr!("search.load_more" => "Load more messages")
        };
        items.push(command(LOAD_MORE, label));
    }
    let empty = if query.trim().is_empty() {
        String::new()
    } else if hosts.searching || people.searching {
        searching()
    } else {
        no_results()
    };
    let note = [hosts.note, people.problem.unwrap_or_default()].into_iter().filter(|said| !said.is_empty()).collect::<Vec<_>>().join(" ");
    Found { items, note, empty }
}

/// One list of both. Each keeps its own order, which need not be by time.
fn newest_first(hosts: Vec<(i64, Item)>, people: Vec<(i64, Item)>) -> Vec<Item> {
    let mut items = Vec::with_capacity(hosts.len() + people.len());
    let mut people = people.into_iter().peekable();
    for (at, item) in hosts {
        while let Some((_, theirs)) = people.next_if(|(theirs, _)| *theirs > at) {
            items.push(theirs);
        }
        items.push(item);
    }
    items.extend(people.map(|(_, item)| item));
    items
}

/// The Hosts' hits where they search, else (and until they answer) what this
/// computer holds.
fn hosts(engine: &mut Engine, query: &str) -> Hosts {
    if !engine.host_search_offered() {
        let (rows, results) = items(engine, query, LIMIT);
        return Hosts { rows, more: None, note: note(&results), searching: false };
    }
    let results = engine.host_search_results();
    let words = query.trim();
    if words.is_empty() {
        return Hosts { rows: Vec::new(), more: None, note: String::new(), searching: false };
    }
    let answered = results.query == words && results.answered;
    // The primary cannot search but a paired Host can: its chats are
    // searched as this computer holds them.
    let primary_local = !engine.host_search_offered_for("");
    let local = |engine: &mut Engine| -> Vec<(i64, Item)> { items(engine, query, LIMIT).0.into_iter().filter(|(_, i)| i.target != LOAD_OLDER).collect() };
    if !answered {
        // Until the Hosts answer the words: what this computer holds.
        return Hosts { rows: local(engine), more: None, note: String::new(), searching: true };
    }
    let now = chrono::Local::now();
    let mut rows: Vec<(i64, Item)> = results
        .hits
        .iter()
        .map(|hit| {
            let snippet = marked(&hit.snippet);
            let when = clarp_core::time_format::chat_stamp(hit.epoch_ms, &now);
            let who = who(&hit.role);
            let known = engine.chat_name(&hit.session);
            let name = if (known == hit.session || known.is_empty()) && !hit.name.is_empty() { hit.name.clone() } else { known };
            let badge = if results.hosts > 1 { engine.host_badge(&hit.session) } else { String::new() };
            let badge = if badge.is_empty() { badge } else { format!(", {badge}") };
            (hit.epoch_ms, Item::message(message_target(&hit.session, &hit.message_id), format!("{name}, {who}, {when}{badge}"), snippet))
        })
        .collect();
    if primary_local {
        rows.extend(local(engine));
    }
    // Only what the reader needs: older history still being indexed, and
    // a Host whose search failed.
    let mut said: Vec<String> = Vec::new();
    if !results.partial.is_empty() {
        said.push(indexing());
    }
    for error in &results.errors {
        // i18n: search page, note under the results: a computer whose search failed; {0} is "<computer>: why"
        said.push(clarp_core::tr!("search.not_searched" => "Not searched: {0}", error));
    }
    Hosts { rows, more: results.more.then_some(results.pending), note: said.join(" "), searching: false }
}

/// A chosen message, until the chat shows it.
#[derive(Debug, Clone)]
struct Jump {
    session: String,
    id: String,
    branch: Option<clarp_core::branches::Source>,
    pane: String,
    direct: bool,
    before: Option<String>,
    /// Target timestamp in Unix epoch ms (when known from search/find), so
    /// backward paging stops once older pages pass it instead of walking the
    /// whole chat history.
    epoch_ms: Option<i64>,
    started: Instant,
    pages: u32,
    /// Already switched the open chat to `coordination=show` for this visit
    /// because the target fell inside hidden coordination/automation turns.
    tried_coordination: bool,
    /// Consecutive ticks where the message is held in the conversation model
    /// while not loading, yet not drawn as a visible row (e.g. folded view).
    held_ticks: u32,
}

/// How a jump to a message is going, for the find bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JumpState {
    /// Nothing under way (or it arrived).
    Idle,
    /// Older pages are being read to reach it.
    Loading { pages: u32 },
    /// It could not be reached.
    Failed,
}

/// Pages of the chat a jump reads at most to reach a message, and their size.
pub const JUMP_PAGES: u32 = 12;
pub const JUMP_PAGE: usize = 250;
/// Safety margin before `target_epoch_ms` before declaring that backward paging
/// has passed the target timestamp.
const PASSED_MARGIN_MS: i64 = 60_000;
/// Maximum idle ticks (80ms each) to wait when a message is already held in the
/// conversation model but still not rendered as a row of its own.
const MAX_HELD_TICKS: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OlderDecision {
    LoadOlder,
    ShowCoordination,
    GiveUp,
}

/// Decides how a jump continues once a message is not in the loaded rows.
fn decide_older(
    target_epoch_ms: Option<i64>,
    oldest_epoch_ms: Option<i64>,
    more: bool,
    pages: u32,
    coordination_hidden: bool,
    tried_coordination: bool,
) -> OlderDecision {
    let passed_target = target_epoch_ms
        .zip(oldest_epoch_ms)
        .is_some_and(|(target, oldest)| oldest < target.saturating_sub(PASSED_MARGIN_MS));
    if passed_target || !more {
        if coordination_hidden && !tried_coordination {
            return OlderDecision::ShowCoordination;
        }
        return OlderDecision::GiveUp;
    }
    if pages < JUMP_PAGES {
        OlderDecision::LoadOlder
    } else if target_epoch_ms.is_none() && coordination_hidden && !tried_coordination {
        OlderDecision::ShowCoordination
    } else {
        OlderDecision::GiveUp
    }
}

thread_local! {
    static JUMP: RefCell<Option<Jump>> = const { RefCell::new(None) };
    static TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    static JUMP_STATE: RefCell<JumpState> = const { RefCell::new(JumpState::Idle) };
}

/// A jump that gave up is no longer said (the find bar opens or closes).
pub fn forget_failed_jump() {
    JUMP_STATE.with(|s| {
        if *s.borrow() == JumpState::Failed {
            *s.borrow_mut() = JumpState::Idle;
        }
    });
}

/// The next page can still arrive. Stop the navigation that was waiting
/// for it so it cannot mark or scroll a dismissed result.
pub(crate) fn cancel_reveal(pane: Option<&str>) {
    let cancelled = JUMP.with_borrow_mut(|j| j.take_if(|j| pane.is_none_or(|p| p == j.pane)).is_some());
    if cancelled {
        TIMER.with_borrow_mut(Option::take);
        JUMP_STATE.with_borrow_mut(|s| *s = JumpState::Idle);
    }
}

/// Dismiss both a visible result and any reveal still waiting for history
/// in this pane. A late page may populate the chat without moving it.
pub(crate) fn dismiss_jump(app: &App, pane: &str) {
    cancel_reveal(Some(pane));
    app.clear_marked(pane, None);
}

/// How the latest jump is going.
pub fn jump_state() -> JumpState {
    JUMP_STATE.with(|s| s.borrow().clone())
}

/// Selecting a search hit opens the tail before it can page back to the
/// requested message. That temporary position is not a read.
pub(crate) fn seeking_message(session: &str) -> bool {
    JUMP.with_borrow(|j| j.as_ref().is_some_and(|jump| jump.session == session))
}

fn set_jump_state(app: &Rc<App>, state: JumpState) {
    if JUMP_STATE.with(|s| *s.borrow() != state) {
        JUMP_STATE.with(|s| *s.borrow_mut() = state);
        crate::find_view::jump_changed(app);
    }
}

/// Opens the chat of a chosen row (`target`: session and message id) and
/// brings the message into view once it shows.
pub fn jump(app: &Rc<App>, target: &str) {
    let Some((session, id)) = split(target) else { return };
    open_message(app, session, id);
}

/// Opens `session` and brings message `id` into view once it shows; the
/// chat alone when no message is named.
pub fn open_message(app: &Rc<App>, session: &str, id: &str) {
    if session.is_empty() {
        return;
    }
    let window = crate::window();
    let direct = window.as_ref().is_some_and(|w| w.get_surface() == "intentions");
    if let Some(window) = &window && people_find::open(app, window, session) {
        if !id.is_empty() {
            start_reveal(app, session, id, None, false);
        }
        return;
    }
    app.engine.borrow_mut().select(&Session::new(session));
    if let Some(window) = window.filter(|w| w.get_surface() != "chats") {
        crate::commands::run(app, &window, "chats");
    } else {
        crate::app::events::pump_opened(app, session);
    }
    if !id.is_empty() {
        start_reveal(app, session, id, None, direct);
    }
}

/// A chosen row's chat and message id.
pub fn split(target: &str) -> Option<(&str, &str)> {
    target.split_once(SEPARATOR)
}

/// Brings message `id` of the open chat `session` into view and marks it,
/// reading older pages until it is loaded.
pub fn reveal(app: &Rc<App>, session: &str, id: &str) {
    start_reveal(app, session, id, None, false);
}

/// A branch jump may page through normal chat history, but must not
/// reveal a different revision, change visibility or follow a reused route.
pub fn reveal_branch(app: &Rc<App>, session: &str, source: clarp_core::branches::Source) {
    let id = source.message_id.clone();
    start_reveal(app, session, &id, Some(source), true);
}

fn start_reveal(app: &Rc<App>, session: &str, id: &str, branch: Option<clarp_core::branches::Source>, direct: bool) {
    let epoch_ms = if !direct {
        app.engine.borrow().search_hit_epoch_ms(session, id)
    } else {
        None
    };
    JUMP.with(|j| {
        *j.borrow_mut() = Some(Jump {
            session: session.to_owned(),
            id: id.to_owned(),
            pane: app.active_id().to_string(),
            branch,
            direct,
            before: None,
            epoch_ms,
            started: Instant::now(),
            pages: 0,
            tried_coordination: false,
            held_ticks: 0,
        });
    });
    set_jump_state(app, JumpState::Idle);
    if !step(app) {
        return end_jump(app);
    }
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(80), || {
        let Some(app) = crate::app() else { return };
        if !step(&app) {
            end_jump(&app);
        }
    });
    TIMER.with(|t| *t.borrow_mut() = Some(timer));
}

/// The chat of a jump that is over may fill its screen again.
fn end_jump(app: &App) {
    TIMER.with_borrow_mut(Option::take);
    if let Some(jump) = JUMP.with_borrow_mut(Option::take) {
        app.refresh(&[Change::HistoryRead(jump.session)]);
    }
}

fn jump_failed(app: &Rc<App>, jump: &Jump) {
    set_jump_state(app, JumpState::Failed);
    if jump.branch.is_some() && app.active_session() == jump.session {
        // i18n: chat, a link opened the source but its exact message was not found
        app.engine.borrow_mut().report_error(&clarp_core::tr!("Source opened. The fork point is unavailable in this view."));
        pump_now(app);
    }
}

/// One look at the jump: false once it is done (or given up).
fn step(app: &Rc<App>) -> bool {
    let Some(jump) = JUMP.with(|j| j.borrow().clone()) else { return false };
    if app.active_id() != jump.pane.as_str()
        || jump.branch.as_ref().is_some_and(|cut| {
            app.active_session() != jump.session
                || !app.engine.borrow().showing_branch_point(&jump.pane, &jump.session, cut)
        })
    {
        // A page may still arrive, but its old pane no longer owns the jump.
        set_jump_state(app, JumpState::Idle);
        return false;
    }
    if jump.started.elapsed() > Duration::from_secs(60) {
        eprintln!("clarp-slint: message search: {} in {} did not show in time", jump.id, jump.session);
        jump_failed(app, &jump);
        return false;
    }
    if let Some(chat) = app.teammate(&jump.session) {
        return step_teammate(app, &jump, &chat);
    }
    if *app.engine.borrow().selected_session() != jump.session {
        set_jump_state(app, JumpState::Idle);
        return false;
    }
    if app.active_session() != jump.session {
        return jump.branch.is_none();
    }
    let (loading, held, more, oldest_epoch_ms, coordination_hidden) = {
        let engine = app.engine.borrow();
        let conversation = engine.conversation(&jump.session);
        // The message may be one of those that were left out.
        let gaps = engine.can_read_whole(&jump.session);
        let oldest = conversation.filter(|_| !gaps).and_then(|c| {
            c.rows().iter().filter(|m| m.revision > 0).find_map(|m| clarp_core::time_format::epoch_ms(&m.timestamp))
        });
        let hidden = !jump.direct && engine.chat_hidden_coordination(&jump.session)
            && !engine.coordination_visit(&jump.session)
            && conversation.is_some_and(|c| {
                clarp_core::coordination::hides(clarp_core::coordination::read_visibility(c.coordination()))
            });
        (
            engine.log_waiting(&jump.session) || conversation.is_none_or(|c| c.loading()),
            conversation.is_some_and(|c| c.index_of(&jump.id).is_some()),
            conversation.is_some_and(|c| (gaps || c.has_more()) && !c.is_empty()),
            oldest,
            hidden,
        )
    };
    if loading {
        return true;
    }
    if let Some(source) = &jump.branch {
        let valid = {
            let engine = app.engine.borrow();
            engine.roster().find(&jump.session).is_some_and(|row| source.refers_to(row))
                && engine.conversation(&jump.session).is_some_and(|chat| {
                    if chat.conversation_id() != source.conversation_id { return false; }
                    let mut rows = chat.rows().iter().filter(|row| row.id == jump.id);
                    match rows.next() {
                        Some(row) => source.matches(row) && rows.next().is_none(),
                        None => !held,
                    }
                })
        };
        if !valid {
            jump_failed(app, &jump);
            return false;
        }
    }
    let drawn = jump.branch.as_ref().is_none_or(|source| {
        held && app.active_messages().is_some_and(|rows| {
            let mut matches = rows.iter().filter(|row| row.id == jump.id.as_str());
            matches.next().is_some_and(|row| row.branch_revision.parse::<i64>().ok() == Some(source.message_revision))
                && matches.next().is_none()
        })
    });
    if drawn && app.reveal_message(&ChatKey::Agent(Session::new(&jump.session)), &jump.id, jump.branch.as_ref()) {
        set_jump_state(app, JumpState::Idle);
        return false;
    }
    if held {
        // In the chat but not drawn as a row of its own yet (wait briefly for
        // the next render, then give up instead of spinning for 60s if folded).
        let ticks = jump.held_ticks + 1;
        if ticks <= MAX_HELD_TICKS {
            JUMP.with(|j| {
                if let Some(jump) = j.borrow_mut().as_mut() {
                    jump.held_ticks = ticks;
                }
            });
            return true;
        }
        eprintln!("clarp-slint: message search: {} in {} is hidden in the current view", jump.id, jump.session);
        jump_failed(app, &jump);
        return false;
    }
    // Direct links and stored fork points can be older than the speculative
    // search limit. Require cursor progress and keep the overall deadline.
    let next = if jump.direct {
        let cursor = app.engine.borrow().conversation(&jump.session)
            .and_then(|chat| chat.rows().first().map(|row| row.id.clone()));
        if more && cursor.is_some() && cursor != jump.before {
            JUMP.with(|j| {
                if let Some(held) = j.borrow_mut().as_mut() { held.before = cursor; }
            });
            OlderDecision::LoadOlder
        } else {
            OlderDecision::GiveUp
        }
    } else {
        decide_older(jump.epoch_ms, oldest_epoch_ms, more, jump.pages, coordination_hidden, jump.tried_coordination)
    };
    match next {
        OlderDecision::LoadOlder => {
            app.engine.borrow_mut().load_older_page(&Session::new(&jump.session), JUMP_PAGE);
            JUMP.with(|j| {
                if let Some(jump) = j.borrow_mut().as_mut() {
                    jump.pages += 1;
                }
            });
            set_jump_state(app, JumpState::Loading { pages: jump.pages + 1 });
            pump_now(app);
            true
        }
        OlderDecision::ShowCoordination => {
            app.engine.borrow_mut().show_coordination(&jump.session);
            JUMP.with(|j| {
                if let Some(jump) = j.borrow_mut().as_mut() {
                    jump.tried_coordination = true;
                    jump.pages = 0;
                    jump.held_ticks = 0;
                }
            });
            set_jump_state(app, JumpState::Loading { pages: 1 });
            pump_now(app);
            true
        }
        OlderDecision::GiveUp => {
            eprintln!("clarp-slint: message search: {} is no longer in {}", jump.id, jump.session);
            jump_failed(app, &jump);
            false
        }
    }
}

/// The same in a chat with a teammate, which its organization reads back to
/// what it found.
fn step_teammate(app: &Rc<App>, jump: &Jump, chat: &ChatKey) -> bool {
    if app.active_name() != jump.session {
        set_jump_state(app, JumpState::Idle);
        return false;
    }
    let (row, reading) = {
        let mut people = app.people.borrow_mut();
        people.reach(chat, &jump.id);
        (people.row_of(chat, &jump.id), people.reaching(chat))
    };
    if app.reveal_message(chat, &row, None) {
        set_jump_state(app, JumpState::Idle);
        return false;
    }
    if reading {
        set_jump_state(app, JumpState::Loading { pages: 1 });
        return true;
    }
    // It is here and not drawn yet, or it is nowhere.
    let ticks = JUMP.with_borrow_mut(|held| held.as_mut().map_or(u32::MAX, |held| {
        held.held_ticks += 1;
        held.held_ticks
    }));
    if ticks > MAX_HELD_TICKS {
        jump_failed(app, jump);
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_teammates_wrote_stands_where_it_belongs_in_time() {
        let hit = |at: i64, name: &str| (at, Item::message(name.into(), name.into(), String::new()));
        let hosts = vec![hit(50, "h50"), hit(20, "h20"), (LAST, command(LOAD_OLDER, "older".into()))];
        let merged = newest_first(hosts, vec![hit(60, "p60"), hit(30, "p30"), hit(10, "p10")]);
        let names: Vec<&str> = merged.iter().map(|item| item.target.as_str()).collect();
        assert_eq!(names, ["p60", "h50", "p30", "h20", "p10", LOAD_OLDER]);
        assert_eq!(newest_first(Vec::new(), vec![hit(1, "p")]).len(), 1);
    }

    #[test]
    fn a_snippet_shows_markdown_punctuation_as_typed() {
        assert_eq!(escape("run `cargo test` *now* [x](y) #1"), "run \\`cargo test\\` \\*now\\* \\[x\\]\\(y\\) \\#1");
    }

    #[test]
    fn the_note_says_only_what_went_wrong() {
        let results = SearchResults { loaded_chats: 1, cached_chats: 3, cache_reading: true, ..SearchResults::default() };
        assert_eq!(note(&results), "");
        let failed = SearchResults { cache_error: "denied".into(), ..SearchResults::default() };
        assert_eq!(super::note(&failed), "Cached chats could not be read: denied");
    }

    #[test]
    fn tabs_count_and_all_shows_a_few_chats_first() {
        let chat = |s: &str| Item { kind: crate::switcher::Kind::Agent, ..command(s, s.to_owned()) };
        let hit = |s: &str| Item::message(s.to_owned(), s.to_owned(), String::new());
        let chats: Vec<Item> = ["a", "b", "c", "d"].iter().map(|s| chat(s)).collect();
        let messages = vec![hit("m1"), hit("m2"), command(LOAD_MORE, "Load more messages".into())];
        let (all, labels) = tabbed(0, chats.clone(), messages.clone());
        assert_eq!(labels, Counts { all: 6, chats: 4, messages: 2, more: true });
        let targets: Vec<&str> = all.iter().map(|i| i.target.as_str()).collect();
        assert_eq!(targets, ["a", "b", "c", SEE_ALL_CHATS, "m1", "m2", LOAD_MORE]);
        assert_eq!(tabbed(1, chats.clone(), messages.clone()).0.len(), 4);
        assert_eq!(tabbed(2, chats, messages).0.len(), 3);
        let (none, labels) = tabbed(0, Vec::new(), Vec::new());
        assert!(none.is_empty());
        assert_eq!(labels, Counts { all: 0, chats: 0, messages: 0, more: false });
    }

    #[test]
    fn jump_stops_once_older_pages_pass_target_and_retries_with_coordination_when_hidden() {
        let target = 1_797_055_735_000_i64;
        // Still newer than target: keep paging backwards.
        assert_eq!(decide_older(Some(target), Some(target + 30_000), true, 1, true, false), OlderDecision::LoadOlder);
        // Within safety margin of target: still keep paging backwards.
        assert_eq!(decide_older(Some(target), Some(target - 30_000), true, 2, true, false), OlderDecision::LoadOlder);
        // Passed target while coordination is hidden: switch to coordination=show instead of walking all history.
        assert_eq!(decide_older(Some(target), Some(target - 120_000), true, 2, true, false), OlderDecision::ShowCoordination);
        // Already tried coordination=show and passed target again: stop immediately.
        assert_eq!(decide_older(Some(target), Some(target - 120_000), true, 2, true, true), OlderDecision::GiveUp);
        // Passed target with coordination already visible: stop immediately.
        assert_eq!(decide_older(Some(target), Some(target - 120_000), true, 2, false, false), OlderDecision::GiveUp);
        // No target timestamp known and reached beginning while coordination hidden: try coordination once.
        assert_eq!(decide_older(None, Some(target), false, 3, true, false), OlderDecision::ShowCoordination);
        assert_eq!(decide_older(None, Some(target), false, 3, true, true), OlderDecision::GiveUp);
        // Page cap stops paging when target is known or coordination already visible.
        assert_eq!(decide_older(Some(target), Some(target + 100_000), true, JUMP_PAGES, false, false), OlderDecision::GiveUp);
        // Unknown target hitting page cap while coordination is hidden tries coordination once.
        assert_eq!(decide_older(None, Some(target), true, JUMP_PAGES, true, false), OlderDecision::ShowCoordination);
        assert_eq!(decide_older(None, Some(target), true, JUMP_PAGES, true, true), OlderDecision::GiveUp);
    }
}
