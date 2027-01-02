//! Sharing one artifact with a link, and opening such a link.
//!
//! The sender's Host seals the artifact as it is and brings it to a server that cannot read it
//! ([`clarp_share`]); the receiver's Host takes it, opens it and files it in the library Received.
//! No app ever holds the content or seals anything. What is made and what is opened is written
//! down first ([`kept`]), and each goes on by itself until it is done, after a broken line and
//! after a restart ([`sending`], [`receiving`]).

pub(crate) mod agents;
pub(crate) mod asking;
mod bare;
mod kept;
mod making;
mod receiving;
mod relay;
mod routes;
mod sending;
mod theirs;
mod words;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

use std::collections::{BTreeSet, HashMap};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use axum::http::StatusCode;
use clarp_kernel::artifacts::OpenLinks;
use clarp_kernel::gallery::Image;
use clarp_kernel::media::Asset;
use clarp_share::{Link, NotALink, Token};
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::Notify;

use self::kept::{Place, Received, ReceivedState, Sent, SentState, Stored};
use self::receiving::{Arrival, Next, Receiver, new_artifact_id};
use self::relay::Relay;
use self::sending::{Left, Sender};
use crate::edge::{ApiError, App};
use crate::fleet::Member;
use crate::gallery::Failure;
use crate::library::{self, libraries};
use crate::media_manage;

pub(crate) use routes::{artifact_links, received_page, routes, share_artifact};
pub(crate) use theirs::{UNNAMED, as_an_agent_reads, files_for_agents, for_agents, found};

/// The folder of all of it in the Host's own.
const FOLDER: &str = "share-links";
/// How long something that did not work waits at first, and at the longest.
const SOON: Duration = Duration::from_secs(2);
const LATEST: Duration = Duration::from_secs(300);
/// How often the server is asked, without anybody looking, how often the open links were used.
const LOOKS: Duration = Duration::from_secs(3600);

/// The links of this Host: those it made, and those it opened.
#[derive(Default)]
pub struct Desk {
    place: OnceLock<Place>,
    /// What is being worked on, by the id of its row, each with what wakes it where it waits.
    at_work: Mutex<HashMap<String, Arc<Notify>>>,
    /// Held while it is written down on an artifact which links lead to it: what was true last stands.
    marking: tokio::sync::Mutex<()>,
    /// Held while a link is opened, so that two apps of one Host open it once.
    opening: tokio::sync::Mutex<()>,
}

impl Desk {
    fn place(&self) -> Result<&Place, ApiError> {
        self.place.get().ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "The folder for shared links cannot be used on this computer.",
            )
        })
    }

    /// Takes up this row; `None` where it is worked on already, and then that is woken.
    fn begin(&self, id: &str) -> Option<Arc<Notify>> {
        let mut at_work = self.at_work.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(busy) = at_work.get(id) {
            busy.notify_one();
            return None;
        }
        let wake = Arc::new(Notify::new());
        at_work.insert(id.to_owned(), wake.clone());
        Some(wake)
    }

    /// Lays it down. False where somebody woke it meanwhile: then there is more to do.
    fn end(&self, id: &str, wake: &Notify) -> bool {
        use futures_util::FutureExt as _;
        let mut at_work = self.at_work.lock().unwrap_or_else(PoisonError::into_inner);
        if wake.notified().now_or_never().is_some() {
            return false;
        }
        at_work.remove(id);
        true
    }
}

fn code(status: StatusCode, code: &str, message: impl Into<String>) -> ApiError {
    let message = message.into();
    let body = json!({ "error": code, "message": message });
    ApiError::custom(status, message, body)
}

fn not_kept(why: &io::Error) -> ApiError {
    code(
        StatusCode::INSUFFICIENT_STORAGE,
        kept::disk(why),
        format!("This could not be written down on this computer: {why}"),
    )
}

/// The server that new links are made at.
fn origin(app: &App) -> Result<&str, ApiError> {
    app.config
        .share_links
        .first()
        .map(String::as_str)
        .ok_or_else(|| {
            code(
                StatusCode::SERVICE_UNAVAILABLE,
                "share_links_off",
                "Sharing with a link is not set up on this computer.",
            )
        })
}

/// Whether this Host was given a server for links. Without one it makes and opens none. What came
/// before stays in the library, and a link that is still open can be ended.
pub(crate) fn offered(app: &App) -> bool {
    origin(app).is_ok()
}

/// Opens the folder, and goes on with what was under way.
pub fn start(app: &App, data_dir: &Path) {
    let place = match Place::open(&data_dir.join(FOLDER)) {
        Ok(place) => app.share_links.place.get_or_init(|| place),
        Err(why) => {
            eprintln!("share links: the folder cannot be used: {why}");
            return;
        }
    };
    for row in place.all_sent() {
        if row.state == SentState::Sending || place.is_ending(&row.id) {
            send(app, &row.id);
        }
    }
    for row in place.all_received() {
        // Opening it may be what stopped this Host: that is not done again without a word.
        let again = row.agreed && row.state == ReceivedState::Downloading;
        if place.is_stopping(&row.receipt_id) || !(again || row.state.rests()) {
            receive(app, &row.receipt_id);
        } else if again && let Err(why) = place.ask_again(&row.receipt_id) {
            eprintln!("share links: a question could not be put again: {why}");
        }
    }
    let (app, rows) = (app.clone(), place.all_sent());
    tokio::spawn(async move {
        // The Host may have stopped between the end of a link and its artifact saying so.
        mark_all(&app, rows).await;
        crate::bound_privacy::links_agreed_to(&app).await;
        loop {
            of_deleted_agents(&app);
            look_at_open(&app).await;
            tokio::time::sleep(LOOKS).await;
        }
    });
}

/// Asks how the links stand that are not over, and has every artifact say what is true of its own.
async fn look_at_open(app: &App) {
    let Ok(place) = app.share_links.place() else {
        return;
    };
    let mut rows = place.all_sent();
    rows.retain(|row| !row.state.over());
    for row in &rows {
        routes::looked_at(app, vec![row.clone()]).await;
    }
    mark_all(app, rows).await;
}

/// Has the artifacts of these links say what is true of them.
async fn mark_all(app: &App, rows: Vec<Sent>) {
    let about: BTreeSet<String> = rows.into_iter().map(|row| row.artifact_id).collect();
    for artifact_id in about {
        mark(app, &artifact_id).await;
    }
}

/// The links of this artifact that somebody can open now, or that are about to be.
fn open_ones(place: &Place, artifact_id: &str, now: i64) -> Option<OpenLinks> {
    let mut all = OpenLinks {
        open: 0,
        ends_at: 0,
        received: 0,
    };
    for row in of_artifact(place, artifact_id) {
        if matches!(
            state_word(place, &row, now),
            "sending" | "open" | "taken" | "ending"
        ) {
            all.open += 1;
            all.ends_at = all.ends_at.max(row.expires_at);
            all.received += row.received;
        }
    }
    (all.open > 0).then_some(all)
}

/// Has the artifact itself say which links lead to it, so that every list of it does.
async fn mark(app: &App, artifact_id: &str) {
    let Ok(place) = app.share_links.place() else {
        return;
    };
    let _one = app.share_links.marking.lock().await;
    let links = open_ones(place, artifact_id, app.clock.now_ms());
    let Some(holder) = library::holder_of(app, artifact_id) else {
        return;
    };
    let kept = holder
        .agent
        .view()
        .books
        .artifacts
        .get(artifact_id)
        .cloned();
    if kept.is_none_or(|kept| kept.share_links == links) {
        return;
    }
    let want = library::Want::Links {
        artifact_id: artifact_id.to_owned(),
        links,
    };
    if let Err(why) = holder.agent.artifact(want).await {
        eprintln!(
            "share links: an artifact does not say which links it has: {}",
            why.0
        );
    }
}

/// An artifact was thrown away here: nobody new gets it by a link. Its links were shown with it
/// alone, so that nobody could end them from now on.
pub(crate) fn thrown_away(app: &App, artifact_id: &str) {
    let Some(place) = app.share_links.place.get() else {
        return;
    };
    end_all(app, place, of_artifact(place, artifact_id));
}

/// What a deleted agent made went with it: its links end like those of what was thrown away.
pub(crate) fn of_deleted_agents(app: &App) {
    let Some(place) = app.share_links.place.get() else {
        return;
    };
    let directory = app.fleet.directory();
    let mut rows = place.all_sent();
    rows.retain(|row| directory.gone.contains_key(&row.agent_id));
    end_all(app, place, rows);
}

fn end_all(app: &App, place: &Place, rows: Vec<Sent>) {
    for row in rows {
        if row.state.over() {
            continue;
        }
        match place.to_end(&row.id) {
            Ok(()) => send(app, &row.id),
            Err(why) => eprintln!(
                "share links: {} leads to what is gone here, and is not ended: {why}",
                row.id
            ),
        }
    }
}

fn longer(wait: Duration) -> Duration {
    (wait * 2).min(LATEST)
}

/// Works on a link this Host made until there is nothing left to do for it.
fn send(app: &App, id: &str) {
    let Some(wake) = app.share_links.begin(id) else {
        return;
    };
    let (app, id) = (app.clone(), id.to_owned());
    tokio::spawn(async move {
        let mut wait = SOON;
        loop {
            let (at, which) = (app.clone(), id.clone());
            let done = tokio::task::spawn_blocking(move || {
                let place = at.share_links.place.get()?;
                let mut row = place.sent(&which)?;
                let origin = row.url.split_once("/s/")?.0.to_owned();
                let sender = Sender {
                    place,
                    relay: &Relay::new(&origin),
                    blobs: &at.blobs,
                    free: &|| place.free(),
                };
                let before = (row.state, row.why.clone());
                let left = sender.go_on(&mut row, at.clock.now_ms());
                if (row.state, row.why.clone()) != before {
                    links_changed(&at, &row.artifact_id);
                }
                Some(left)
            });
            match done.await {
                Ok(Some(Ok(Left::Nothing)) | None) => {
                    if app.share_links.end(&id, &wake) {
                        return;
                    }
                    wait = SOON;
                }
                Ok(Some(Ok(Left::Later) | Err(_))) | Err(_) => {
                    let woken = tokio::time::timeout(wait, wake.notified()).await.is_ok();
                    wait = if woken { SOON } else { longer(wait) };
                }
            }
        }
    });
}

/// Works on a link that was opened here until what it leads to is in the library.
fn receive(app: &App, receipt_id: &str) {
    let Some(wake) = app.share_links.begin(receipt_id) else {
        return;
    };
    let (app, id) = (app.clone(), receipt_id.to_owned());
    tokio::spawn(async move {
        let mut wait = SOON;
        loop {
            match step(&app, &id).await {
                Some(true) => wait = SOON,
                Some(false) => {
                    let woken = tokio::time::timeout(wait, wake.notified()).await.is_ok();
                    wait = if woken { SOON } else { longer(wait) };
                }
                None => {
                    if app.share_links.end(&id, &wake) {
                        return;
                    }
                }
            }
        }
    });
}

/// One step of a receipt: whether it goes on at once (`true`) or after a while, and `None` when
/// it is over.
async fn step(app: &App, receipt_id: &str) -> Option<bool> {
    let (at, which) = (app.clone(), receipt_id.to_owned());
    let (mut row, next) = tokio::task::spawn_blocking(move || {
        let place = at.share_links.place.get()?;
        let mut row = place.received(&which)?;
        let origin = row.url.split_once("/s/").map_or("", |(origin, _)| origin);
        let relay = Relay::new(origin);
        let receiver = Receiver {
            place,
            relay: &relay,
            blobs: &at.blobs,
            free: &|| place.free(),
            takes: &|new, assets| library::would_take(&at, new, assets),
            in_library: &|row| Handle::current().block_on(in_library(&at, row)),
            take_back: &|files| Handle::current().block_on(take_back(&at, files)),
        };
        let before = (row.state, row.why.clone());
        let next = receiver.go_on(&mut row, at.clock.now_ms(), &|row| {
            received_changed(&at, row);
        });
        if (row.state, row.why.clone()) != before {
            received_changed(&at, &row);
        }
        Some((row, next))
    })
    .await
    .ok()??;
    let arrival = match next {
        Ok(Next::File(arrival)) => arrival,
        Ok(Next::Later) | Err(_) => return Some(false),
        Ok(Next::Over) => return None,
    };
    let filed = file(app, *arrival).await;
    let (at, place) = (app.clone(), app.share_links.place.get()?.clone());
    tokio::task::spawn_blocking(move || {
        let relay = Relay::new("");
        let receiver = Receiver {
            place: &place,
            relay: &relay,
            blobs: &at.blobs,
            free: &|| place.free(),
            takes: &|_, _| Ok(()),
            in_library: &|row| Handle::current().block_on(in_library(&at, row)),
            take_back: &|files| Handle::current().block_on(take_back(&at, files)),
        };
        let goes_on = match filed {
            Ok(()) => receiver.filed(&mut row).is_ok(),
            Err(Unfiled::Refused(why)) => {
                eprintln!("share links: what came is no artifact here: {why}");
                receiver.failed(&mut row, receiving::DAMAGED).is_ok()
            }
            Err(Unfiled::Later(why)) => {
                eprintln!("share links: what came was not filed yet: {why}");
                false
            }
        };
        received_changed(&at, &row);
        goes_on
    })
    .await
    .ok()
}

enum Unfiled {
    Refused(String),
    Later(String),
}

/// Has one of its files where the apps are given files from, as any that an agent publishes. No
/// gallery has it, so none is told of it.
async fn keep(app: &App, holder: &Member, asset: Asset) -> Result<(), String> {
    let (blobs, name, most) = (app.blobs.clone(), asset.blob(), asset.bytes as usize);
    let bytes = tokio::task::spawn_blocking(move || blobs.read(&name, 0, most)).await;
    let bytes = bytes
        .map_err(|why| why.to_string())?
        .map_err(|why| why.to_string())?;
    let image = Image::new(asset.clone(), holder.record.agent_id.clone());
    app.gallery
        .ask(move |store| store.publish(image, &bytes))
        .await
        .map_err(|why| why.words().to_owned())?;
    let kept = media_manage::journal(app, holder, asset).await;
    kept.map_err(|why| why.0)
}

/// Whether the artifact of a receipt is in the library, also where it was thrown away since.
///
/// # Errors
/// It cannot be told: the agent that holds what came did not open, or could not be read at all.
async fn in_library(app: &App, row: &Received) -> io::Result<bool> {
    let unknown = || io::Error::other("what came is not open");
    let Some(holder) = app.fleet.directory().received().cloned() else {
        let left = app.fleet.left_out();
        let all = left.not_run_counts().is_empty() && !left.counts().contains_key("agent");
        return if all || row.stored.is_empty() {
            Ok(false)
        } else {
            Err(unknown())
        };
    };
    // Until then its books are empty.
    holder.agent.opened().await;
    let view = holder.agent.view();
    if view.books.artifacts.any(&row.artifact_id).is_some() {
        return Ok(true);
    }
    if view.broken.is_some() && !row.stored.is_empty() {
        return Err(unknown());
    }
    Ok(false)
}

/// Takes files out of the store that came for an artifact which is not to be: none that another
/// artifact, a gallery or the portrait of an agent has as well.
async fn take_back(app: &App, files: &[Stored]) -> io::Result<()> {
    let directory = app.fleet.directory();
    let failed = |why: Failure| io::Error::other(why.words().to_owned());
    for Stored { asset, is_new } in files.iter().cloned() {
        let mut members = directory.members.iter().chain(&directory.janitors);
        let is_face = members.any(|member| {
            let mut faces = member.record.portraits.iter();
            faces.any(|face| face.sha256 == asset.sha256)
        });
        // The text of a page is kept under such a name too, and no gallery knows of it.
        let is_page = asset.extension.eq_ignore_ascii_case(".html");
        let with_bytes = is_new && !is_face && !is_page;
        let now = app.clock.now_ms();
        let taken = app
            .gallery
            .ask(move |store| store.take_back(&asset, with_bytes, now));
        taken.await.map_err(failed)?;
    }
    // The writer removes bytes after it has answered, and before it answers the next.
    app.gallery.ask(|_| Ok(())).await.map_err(failed)
}

/// Files what came in Received. Done again after a restart in the middle, it is there once.
async fn file(app: &App, arrival: Arrival) -> Result<(), Unfiled> {
    let later = |why: &dyn std::fmt::Display| Unfiled::Later(why.to_string());
    let holder = match app.fleet.ensure_received().await {
        Ok(Ok(holder)) => holder,
        Ok(Err(why)) => return Err(Unfiled::Later(format!("{why:?}"))),
        Err(why) => return Err(later(&why.0)),
    };
    libraries::ensure_received(app, &holder.record.agent_id)
        .await
        .map_err(|why| Unfiled::Later(format!("{why:?}")))?;
    let Arrival { new, assets } = arrival;
    for asset in assets {
        let asset = Asset {
            session: holder.record.session.clone(),
            ..asset
        };
        keep(app, &holder, asset).await.map_err(|why| later(&why))?;
    }
    library::file_received(&holder, new)
        .await
        .map_err(|why| match why {
            library::NotFiled::Refused(why) => Unfiled::Refused(why),
            library::NotFiled::Later(why) => Unfiled::Later(why),
        })?;
    libraries::changed(app);
    Ok(())
}

/// What the apps are told of a receipt. The link is never in it.
fn shown(row: &Received) -> Value {
    let arrived = matches!(row.state, ReceivedState::Filed | ReceivedState::Done);
    let state = match row.state {
        ReceivedState::Taking => "taking",
        ReceivedState::Downloading => "downloading",
        ReceivedState::Filed | ReceivedState::Done => "received",
        ReceivedState::Asks => "asks",
        ReceivedState::Failed => "failed",
        ReceivedState::Stopped => "stopped",
    };
    json!({
        "receipt_id": row.receipt_id,
        "state": state,
        "reason": row.why,
        "bytes": row.bytes,
        "bytes_here": row.here,
        "artifact_id": arrived.then_some(&row.artifact_id),
        "title": row.title,
        "type": row.kind,
        "from_name": row.from_name,
        "sent_at": row.sent_at,
        "created_at": row.created_at,
    })
}

/// Every connection is told of it, also one that may not read what came: so it says how far it
/// is, and not what it is or who sent it.
fn received_changed(app: &App, row: &Received) {
    let mut received = shown(row);
    if let Some(fields) = received.as_object_mut() {
        for theirs in ["title", "type", "from_name", "sent_at"] {
            fields.remove(theirs);
        }
    }
    let event = json!({ "type": "received_changed", "received": received });
    app.hub.publish(event, app.clock.now_ms());
}

fn links_changed(app: &App, artifact_id: &str) {
    let event = json!({ "type": "artifact_links_changed", "artifact_id": artifact_id });
    app.hub.publish(event, app.clock.now_ms());
    let (app, artifact_id) = (app.clone(), artifact_id.to_owned());
    tokio::spawn(async move { mark(&app, &artifact_id).await });
}

/// What became of a text that was handed in as a link.
enum Opening {
    /// It is this Host's own link, to this artifact of it.
    Own(String),
    Receipt(Box<Received>),
}

/// Opens a link. One that was opened here before is gone on with, or shown again.
async fn open(app: &App, text: &str) -> Result<Opening, ApiError> {
    let place = app.share_links.place()?;
    // Without a server of its own every link would seem to come from a wrong place.
    let newest = self::origin(app)?;
    let origins: Vec<&str> = app.config.share_links.iter().map(String::as_str).collect();
    let link = Link::read(text, &origins).map_err(|why| {
        let (name, words) = match why {
            NotALink::Cut => ("damaged", "This link is damaged. Ask for it again."),
            NotALink::Elsewhere => (
                "elsewhere",
                "This link was made at a place this Pod does not use.",
            ),
            NotALink::Other => ("no_link", "This is not a link to something shared in Pod."),
        };
        code(StatusCode::BAD_REQUEST, name, words)
    })?;
    let origin = origins
        .iter()
        .find(|origin| text.trim().starts_with(*origin))
        .copied()
        .unwrap_or(newest);
    let _one = app.share_links.opening.lock().await;
    if let Some(own) = place.sent(link.id()) {
        return Ok(Opening::Own(own.artifact_id));
    }
    let before = place
        .all_received()
        .into_iter()
        .filter(|row| row.id == link.id())
        .max_by_key(|row| row.created_at);
    if let Some(row) = before {
        match row.state {
            ReceivedState::Taking | ReceivedState::Downloading | ReceivedState::Asks => {
                // Whoever opens it again wants it again.
                place.no_longer_to_stop(&row.receipt_id);
                receive(app, &row.receipt_id);
                return Ok(Opening::Receipt(Box::new(row)));
            }
            ReceivedState::Filed | ReceivedState::Done
                if library::holder_of(app, &row.artifact_id).is_some() =>
            {
                return Ok(Opening::Receipt(Box::new(row)));
            }
            // It failed or was stopped, or was deleted here since: it is asked for anew. With the token it was
            // taken with, where that is left, since one person's link knows no other.
            _ if !row.taker.is_empty() => {
                let row = Received {
                    state: ReceivedState::Taking,
                    why: String::new(),
                    url: link.expose(origin),
                    // One that was thrown away keeps its id, and would not be seen again.
                    artifact_id: new_artifact_id(),
                    agreed: false,
                    stored: Vec::new(),
                    ..row
                };
                place.keep_received(&row).map_err(|why| not_kept(&why))?;
                receive(app, &row.receipt_id);
                return Ok(Opening::Receipt(Box::new(row)));
            }
            _ => {}
        }
    }
    let taker = Token::new().map_err(|_| no_secrets())?;
    let row = Received {
        receipt_id: crate::ids::hex(16),
        id: link.id().to_owned(),
        url: link.expose(origin),
        taker: taker.expose().to_owned(),
        state: ReceivedState::Taking,
        why: String::new(),
        created_at: app.clock.now_ms(),
        bytes: 0,
        here: 0,
        artifact_id: new_artifact_id(),
        title: String::new(),
        kind: String::new(),
        from_name: String::new(),
        sent_at: 0,
        agreed: false,
        stored: Vec::new(),
    };
    // Written down before the server is asked: an answer that is lost is asked for again.
    place.keep_received(&row).map_err(|why| not_kept(&why))?;
    receive(app, &row.receipt_id);
    Ok(Opening::Receipt(Box::new(row)))
}

fn no_secrets() -> ApiError {
    code(
        StatusCode::INTERNAL_SERVER_ERROR,
        "no_random",
        "This computer could not make a key.",
    )
}

/// The links of one artifact as the apps are told of them, the newest first.
fn of_artifact(place: &Place, artifact_id: &str) -> Vec<Sent> {
    let mut rows = place.all_sent();
    rows.retain(|row| row.artifact_id == artifact_id);
    rows.sort_by_key(|row| std::cmp::Reverse(row.created_at));
    rows
}

fn state_word(place: &Place, row: &Sent, now: i64) -> &'static str {
    if place.is_ending(&row.id) && row.state != SentState::Failed {
        return "ending";
    }
    match row.state {
        SentState::Sending => "sending",
        SentState::Open | SentState::Taken if row.expires_at <= now => "expired",
        SentState::Open => "open",
        SentState::Taken => "taken",
        SentState::Expired => "expired",
        SentState::Ended => "ended",
        SentState::Failed => "failed",
    }
}

/// A link as its sender is shown it. `url` is left out for whoever did not make it themselves.
fn link_row(place: &Place, row: &Sent, now: i64, with_url: bool) -> Value {
    let state = state_word(place, row, now);
    // It is not over until the server was told, and it is tried until then.
    let reason = match state {
        "ending" => "unreachable",
        _ => row.why.as_str(),
    };
    json!({
        "link_id": row.id,
        "artifact_id": row.artifact_id,
        "url": with_url.then_some(&row.url),
        "state": state,
        "reason": reason,
        "created_at": row.created_at,
        "expires_at": row.expires_at,
        "one_person": row.one_person,
        "from_name": row.from_name,
        "made_by": row.made_by,
        "taken": row.taken,
        "received": row.received,
        "bytes": row.bytes,
    })
}
