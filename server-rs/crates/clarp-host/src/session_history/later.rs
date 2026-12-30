//! A chat switched when the turn that runs in it has ended.
//!
//! An agent that asks for a fresh or a saved chat of its own asks in the middle of a turn, and
//! a chat is only switched while its agent rests. With `"when": "turn_end"` the Host keeps the
//! request and does it once the agent has nothing left to do. It does nothing if the chat became
//! another one meanwhile, and a newer request of the same agent's takes its place. It is kept in
//! memory: a Host that restarts before the turn ends has forgotten it.

use std::time::Duration;

use super::*;

/// What is done when the turn has ended.
#[derive(Debug, Clone)]
pub(super) enum Switch {
    New,
    Restore(String),
}

/// The newest request of each agent, by its id.
static NEWEST: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
static NUMBER: AtomicU64 = AtomicU64::new(1);

/// How often an agent is looked at while nothing of it is told: a move to another tool holds a
/// chat without saying when it is over.
const LOOKED_EVERY: Duration = Duration::from_secs(1);

fn newest() -> std::sync::MutexGuard<'static, HashMap<String, u64>> {
    NEWEST
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Whether the body asks for the end of the turn; `Err` for a word it does not know.
fn at_turn_end(asked: &Value) -> Result<bool, Box<Response>> {
    match asked.get("when") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::String(when)) if when == "now" => Ok(false),
        Some(Value::String(when)) if when == "turn_end" => Ok(true),
        Some(_) => Err(Box::new(routes::bad_request_response(
            "invalid when; expected 'now' or 'turn_end'",
        ))),
    }
}

/// Keeps the switch for the end of the turn where the body asks for that and a turn runs, and
/// says so (202). `None`: it is to be done now, as the body says.
pub(super) fn kept(
    app: &App,
    member: &Arc<Member>,
    body: &Bytes,
    switch: &Switch,
) -> Option<Response> {
    let asked: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    match at_turn_end(&asked) {
        Ok(true) => {}
        Ok(false) => return None,
        Err(refused) => return Some(*refused),
    }
    if !routes::is_agent_busy(member) {
        return None;
    }
    // What the request says of the chat is checked now, and again when it is done.
    if let Err(refused) = routes::check_switch(app, member, body) {
        return Some(*refused);
    }
    let record = &member.record;
    let mut bound = asked;
    bound["expected_agent_id"] = json!(record.agent_id);
    bound["expected_conversation_id"] = json!(record.conversation_id);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    newest().insert(record.agent_id.clone(), number);
    let session = record.session.clone();
    let body = Bytes::from(bound.to_string());
    tokio::spawn(done_when_idle(
        app.clone(),
        member.clone(),
        body,
        switch.clone(),
        number,
    ));
    let answer = json!({
        "ok": true, "scheduled": true, "when": "turn_end", "session": session,
    });
    Some((StatusCode::ACCEPTED, Json(answer)).into_response())
}

async fn done_when_idle(app: App, member: Arc<Member>, body: Bytes, switch: Switch, number: u64) {
    let agent_id = member.record.agent_id.clone();
    let session = &member.record.session;
    let mut views = member.agent.views();
    loop {
        if newest().get(&agent_id) != Some(&number) {
            return;
        }
        let Some(now) = app.fleet.directory().named(&agent_id).cloned() else {
            break;
        };
        if !routes::is_agent_busy(&now) {
            let before = now.agent.view().status.head_revision;
            let response = match &switch {
                Switch::New => routes::begin_new(&app, &now, &body).await,
                Switch::Restore(id) => routes::begin_restored(&app, &now, id, &body).await,
            };
            // A message that came first has its turn first, also one whose turn is over by now.
            // Whether the chat is still the one the request named is checked again each time.
            let overtaken = response.status() == StatusCode::CONFLICT
                && now.agent.view().status.head_revision != before;
            if response.status().is_success() || !(overtaken || routes::is_agent_busy(&now)) {
                eprintln!(
                    "clarp-host: the chat of {session} switched at the end of its turn -> {}",
                    response.status().as_u16()
                );
                break;
            }
        }
        if let Ok(Err(_)) = tokio::time::timeout(LOOKED_EVERY, views.changed()).await {
            break;
        }
    }
    let mut newest = newest();
    if newest.get(&agent_id) == Some(&number) {
        newest.remove(&agent_id);
    }
}
