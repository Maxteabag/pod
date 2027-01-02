//! Prepare a provider connection without taking over the current Oracle call.
use super::*;
use axum::{http::header, response::Response};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

const OWNER_LIMIT: usize = 8;
const HOST_LIMIT: usize = 128;
const MISSING: Refusal = (
    StatusCode::NOT_FOUND,
    "Oracle connection ticket unavailable",
);
const BUSY: Refusal = (StatusCode::CONFLICT, "Oracle connection ticket is in use");
const FULL: Refusal = (
    StatusCode::SERVICE_UNAVAILABLE,
    "Oracle connection ticket limit reached",
);

type TicketKey = (String, String);
type Entries = HashMap<TicketKey, Arc<AsyncMutex<Ticket>>>;

#[derive(Default)]
pub(in crate::oracle::call) struct Tickets(Mutex<Entries>);

struct Ticket {
    expires_at: i64,
    offer: Offer,
    selection: Selection,
    config: Value,
    answer: String,
    provider: Provider,
    video: bool,
}

impl Tickets {
    fn entries(&self) -> MutexGuard<'_, Entries> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn prune(entries: &mut Entries, now: i64) {
        entries.retain(|_, entry| {
            entry
                .try_lock()
                .map_or(true, |ticket| ticket.expires_at > now)
        });
    }

    fn room(entries: &Entries, owner: &str) -> bool {
        entries.len() < HOST_LIMIT
            && entries
                .keys()
                .filter(|(candidate, _)| candidate == owner)
                .count()
                < OWNER_LIMIT
    }

    fn insert(&self, now: i64, key: TicketKey, ticket: Ticket) -> Result<(), Refusal> {
        let mut entries = self.entries();
        Self::prune(&mut entries, now);
        if !Self::room(&entries, &key.0) {
            return Err(FULL);
        }
        if entries.contains_key(&key) {
            return Err(UNAVAILABLE);
        }
        entries.insert(key, Arc::new(AsyncMutex::new(ticket)));
        Ok(())
    }

    fn lock(&self, now: i64, key: &TicketKey) -> Result<OwnedMutexGuard<Ticket>, Refusal> {
        let mut entries = self.entries();
        Self::prune(&mut entries, now);
        entries
            .get(key)
            .ok_or(MISSING)?
            .clone()
            .try_lock_owned()
            .map_err(|_| BUSY)
    }

    fn replace(&self, key: TicketKey, next: TicketKey, ticket: Ticket) -> Result<(), Refusal> {
        let mut entries = self.entries();
        if key != next && entries.contains_key(&next) {
            return Err(UNAVAILABLE);
        }
        entries.remove(&key);
        entries.insert(next, Arc::new(AsyncMutex::new(ticket)));
        Ok(())
    }
}

fn seconds(app: &App) -> i64 {
    app.clock.now_ms().div_euclid(1000)
}

fn expiry(app: &App, response: &Value) -> Result<i64, Refusal> {
    response["expires_at"]
        .as_i64()
        .filter(|until| *until > seconds(app))
        .ok_or(UNAVAILABLE)
}

fn no_store(outcome: Start) -> Result<Response, ApiError> {
    let payload = outcome.map_err(error)?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(payload),
    )
        .into_response())
}

pub(super) async fn prepare(
    State(app): State<App>,
    _: ActingAgent,
    Extension(principal): Extension<Principal>,
    Json(raw): Json<Value>,
) -> Result<Response, ApiError> {
    let owner = owner(&principal)?;
    let offer: Offer = decode(raw)?;
    offer.validate().map_err(error)?;
    let job = tokio::spawn(async move {
        let (provider, key, settings) = provider_for(&app, &offer)?;
        let tickets = &app.oracle.calls.tickets;
        {
            let mut entries = tickets.entries();
            Tickets::prune(&mut entries, seconds(&app));
            if !Tickets::room(&entries, &owner) {
                return Err(FULL);
            }
        }
        let asked = read_offer(&app, &offer).await?;
        let prepared = setup(&app, owner.clone(), asked, key, false).await?;
        let config = prepared.config(&settings);
        let (_, response) = provider.ticket(None, offer.transport(), &config).await?;
        let ticket_id = response["id"]
            .as_str()
            .filter(|id| provider.accepts_id(id))
            .ok_or(UNAVAILABLE)?;
        let expires_at = expiry(&app, &response)?;
        let answer = provider.answer(&response).ok_or(UNAVAILABLE)?;
        let video = video(&offer.sdp, answer);
        let result = json!({
            "attempt_id": offer.attempt_id, "ticket_id": ticket_id, "expires_at": expires_at,
            "sdp": answer, "mode": "api", "model": MODEL, "voice": config["audio"]["output"]["voice"],
            "video": video, "speech_eagerness": config["speech_eagerness"],
        });
        let selection = (prepared.call.asked, prepared.agent);
        let ticket = Ticket {
            expires_at,
            offer,
            selection,
            config,
            answer: answer.to_owned(),
            provider,
            video,
        };
        tickets.insert(seconds(&app), (owner, ticket_id.to_owned()), ticket)?;
        Ok(result)
    });
    no_store(job.await.unwrap_or(Err(UNAVAILABLE)))
}

#[derive(Deserialize)]
struct Refresh {
    ticket_id: String,
    #[serde(flatten)]
    offer: Offer,
}

pub(super) async fn refresh(
    State(app): State<App>,
    _: ActingAgent,
    Extension(principal): Extension<Principal>,
    Json(raw): Json<Value>,
) -> Result<Response, ApiError> {
    let owner = owner(&principal)?;
    let Refresh {
        ticket_id,
        mut offer,
    } = decode(raw)?;
    offer.validate().map_err(error)?;
    if !opaque_id(&ticket_id) {
        return Err(error(BAD_REQUEST));
    }
    let job = tokio::spawn(async move {
        let key_id = (owner.clone(), ticket_id);
        let tickets = &app.oracle.calls.tickets;
        let old = tickets.lock(seconds(&app), &key_id)?;
        if old.offer.attempt_id != offer.attempt_id {
            return Err(MISSING);
        }
        let (provider, key, settings) = provider_for(&app, &offer)?;
        if !provider.same_account(&old.provider) {
            return Err(STALE);
        }
        let asked = read_offer(&app, &offer).await?;
        let prepared = setup(&app, owner.clone(), asked, key, false).await?;
        let config = prepared.config(&settings);
        let (status, response) = provider
            .ticket(Some(&key_id.1), offer.transport(), &config)
            .await?;
        let expires_at = expiry(&app, &response)?;
        let (next, answer, video) = if status == StatusCode::OK {
            (key_id.1.clone(), None, old.video)
        } else {
            let next = response["id"]
                .as_str()
                .filter(|id| provider.accepts_id(id))
                .ok_or(UNAVAILABLE)?;
            let answer = provider.answer(&response).ok_or(UNAVAILABLE)?;
            (next.to_owned(), Some(answer), video(&offer.sdp, answer))
        };
        let result = json!({
            "attempt_id": offer.attempt_id, "ticket_id": next, "expires_at": expires_at,
            "replaced": status == StatusCode::CREATED, "sdp": answer, "video": video,
        });
        if status == StatusCode::OK {
            offer.sdp.clone_from(&old.offer.sdp);
            offer.dcid = old.offer.dcid;
        }
        let retained_answer = answer.unwrap_or(&old.answer).to_owned();
        let selection = (prepared.call.asked, prepared.agent);
        let ticket = Ticket {
            expires_at,
            offer,
            selection,
            config,
            answer: retained_answer,
            provider,
            video,
        };
        tickets.replace(key_id, (owner, next), ticket)?;
        Ok(result)
    });
    no_store(job.await.unwrap_or(Err(UNAVAILABLE)))
}

#[derive(Deserialize)]
struct Attach {
    attempt_id: String,
    ticket_id: String,
    session_id: String,
}

pub(super) async fn attach(
    State(app): State<App>,
    ActingAgent(by_a_tool): ActingAgent,
    Extension(principal): Extension<Principal>,
    Json(raw): Json<Value>,
) -> Answered {
    let owner = owner(&principal)?;
    let request: Attach = decode(raw)?;
    if ![&request.attempt_id, &request.ticket_id, &request.session_id]
        .into_iter()
        .all(|id| opaque_id(id))
    {
        return Err(error(BAD_REQUEST));
    }
    let attempts = &app.oracle.calls.webrtc;
    let fingerprint = Sha256::digest(python::canonical(&json!({
        "attach": [&request.attempt_id, &request.session_id],
    })))
    .into();
    if let Ok(attempt) = attempts.get(&owner, &request.attempt_id) {
        return attempt
            .attached_result(fingerprint)
            .map(Json)
            .map_err(error);
    }
    let ticket_key = (owner.clone(), request.ticket_id);
    let ticket = app
        .oracle
        .calls
        .tickets
        .lock(seconds(&app), &ticket_key)
        .map_err(error)?;
    if ticket.offer.attempt_id != request.attempt_id {
        return Err(error(MISSING));
    }
    let (provider, key, _) = provider_for(&app, &ticket.offer).map_err(error)?;
    if !provider.same_account(&ticket.provider) {
        return Err(error(STALE));
    }
    let id = request.session_id;
    if !provider.accepts_id(&id) {
        return Err(error(BAD_REQUEST));
    }
    let (attempt, started) = attempts
        .reserve(&owner, &request.attempt_id, fingerprint)
        .map_err(error)?;
    if !started {
        return attempt
            .attached_result(fingerprint)
            .map(Json)
            .map_err(error);
    }
    attempt.by_a_tool.has_a_part(by_a_tool);
    let (reply, waiting) = oneshot::channel();
    tokio::spawn(async move {
        let started = async {
            let claimed = claim(&app, &owner).await?;
            let setup = setup(&app, owner, ticket.selection.clone(), key, true).await?;
            if attempt.closing() {
                return Err(STALE);
            }
            let socket = provider
                .attach_ready(&id)
                .await
                .map_err(|_| (StatusCode::BAD_GATEWAY, "Oracle Live sideband unavailable"))?;
            app.oracle.calls.tickets.entries().remove(&ticket_key);
            let voice = ticket.config["audio"]["output"]["voice"]
                .as_str()
                .ok_or(UNAVAILABLE)?
                .to_owned();
            let result = json!({
                "attempt_id": request.attempt_id, "session_id": id, "attached": true,
                "mode":"api", "model": MODEL, "voice": voice, "video": ticket.video,
            });
            let upstream =
                Upstream::attached(socket, setup.key()?.to_owned(), id, provider, ticket.video);
            let stored_voice = (ticket.config["store"] == true).then_some(voice);
            Ok((setup, claimed, result, upstream, stored_voice))
        }
        .await;
        drop(ticket);
        carry_started(&app, attempt, reply, started).await;
    });
    waiting
        .await
        .unwrap_or(Err(UNAVAILABLE))
        .map(Json)
        .map_err(error)
}

#[derive(Deserialize)]
struct Fork {
    source_session_id: String,
    #[serde(flatten)]
    offer: Offer,
}

pub(super) async fn fork(
    State(app): State<App>,
    ActingAgent(by_a_tool): ActingAgent,
    Extension(principal): Extension<Principal>,
    Json(raw): Json<Value>,
) -> Answered {
    let owner = owner(&principal)?;
    let fingerprint = Sha256::digest(python::canonical(&json!({"fork": raw}))).into();
    let Fork {
        source_session_id,
        mut offer,
    } = decode(raw)?;
    offer.validate().map_err(error)?;
    if !opaque_id(&source_session_id) {
        return Err(error(BAD_REQUEST));
    }
    let attempts = &app.oracle.calls.webrtc;
    let (attempt, started) = attempts
        .reserve(&owner, &offer.attempt_id, fingerprint)
        .map_err(error)?;
    if !started {
        return attempt.start_result().map(Json).map_err(error);
    }
    attempt.by_a_tool.has_a_part(by_a_tool);
    let (reply, waiting) = oneshot::channel();
    tokio::spawn(async move {
        let started = async {
            let (provider, key, settings) = provider_for(&app, &offer)?;
            if !provider.accepts_id(&source_session_id) {
                return Err(BAD_REQUEST);
            }
            let missing = (
                StatusCode::CONFLICT,
                "Oracle recording is unavailable or not finalized",
            );
            if settings["store_sessions"] != true {
                return Err(missing);
            }
            let claimed = claim(&app, &owner).await?;
            let (thread, voice) = with_memory(&app, |memory| {
                memory
                    .stored_live_session(&owner, Some(&source_session_id))
                    .map(|(thread, stored)| (thread.to_owned(), stored.voice.clone()))
            })
            .await
            .map_err(|_| UNAVAILABLE)?
            .ok_or(missing)?;
            if offer.thread_id.as_ref().is_some_and(|id| id != &thread) || offer.new_conversation {
                return Err(missing);
            }
            offer.thread_id = Some(thread);
            let asked = read_offer(&app, &offer).await?;
            let setup = setup(&app, owner, asked, key, true).await?;
            if attempt.closing() {
                return Err(STALE);
            }
            let (id, answer, socket) = provider.fork(&source_session_id, offer.transport()).await?;
            let video = video(&offer.sdp, &answer);
            let result = json!({
                "attempt_id": offer.attempt_id, "session_id": id, "forked_from": source_session_id,
                "sdp": answer, "mode":"api", "model":MODEL, "voice":voice, "video":video,
            });
            let upstream = Upstream::attached(socket, setup.key()?.to_owned(), id, provider, video);
            Ok((setup, claimed, result, upstream, Some(voice)))
        }
        .await;
        carry_started(&app, attempt, reply, started).await;
    });
    waiting
        .await
        .unwrap_or(Err(UNAVAILABLE))
        .map(Json)
        .map_err(error)
}
