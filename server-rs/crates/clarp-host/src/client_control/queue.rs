use super::*;
use std::collections::HashSet;
use tokio::time::{Duration, Instant, timeout_at};

const DAY: i64 = 86_400_000;
/// How long an expired delivered press keeps its app marked when no receipt has arrived yet.
const EXPIRED_TAIL_MS: i64 = 60_000;
/// The longest that a caller waits for an app, and what an app has for a press nobody waits for.
const WAIT_MS: u64 = 15_000;
const MAX_PENDING: usize = 1024;
const HISTORY: usize = 512;

// A small ordered index keeps queries independent of old payload sizes. Payloads
// are committed with their index, and a receipt with its optional new state.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Index(Vec<Entry>);

#[derive(Serialize, Deserialize)]
struct Entry {
    id: String,
    device: String,
    created: i64,
    pending: bool,
    #[serde(default = "unknown_source")]
    source: Option<clarp_kernel::conversation::Sender>,
    /// An agent sent it in a turn of its user's own. Of a command from before this was kept
    /// nobody knows it.
    #[serde(default)]
    asked_for: bool,
    #[serde(default)]
    sign_in: Option<String>,
    #[serde(default)]
    delivered: bool,
    #[serde(default)]
    narrowed: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    agent_id: Option<String>,
    /// It presses what is in front now. An app that comes back later has another page there.
    #[serde(default)]
    until: Option<i64>,
    /// Timed out before a receipt arrived; kept marked for [`EXPIRED_TAIL_MS`] or until its
    /// receipt clears it.
    #[serde(default)]
    expired: bool,
}

// Old pending entries lack an authenticated author. Never count them as
// the user. An explicitly null source denotes the owner's own command.
fn unknown_source() -> Option<clarp_kernel::conversation::Sender> {
    Some(super::attribution::unknown())
}

impl Entry {
    /// The command as it is told: with who has the app do it, and whether the user had asked them
    /// to. Both are null where it is the user's own, and only there. That goes by what the queue
    /// knows of the caller, not by what the caller wrote.
    /// `agents`: what the agents of this Host are called.
    fn told(&self, agents: &HashSet<String>, mut command: Value) -> Value {
        let by = self.source.as_ref().map(|source| {
            let actor = command["actor"].as_str().unwrap_or_default();
            attribution::name(source, actor, agents)
        });
        let turn = by.as_ref().map(|_| match self.asked_for {
            true => "owner",
            false => "person",
        });
        command["by_agent"] = json!(by);
        command["turn"] = json!(turn);
        command
    }

    /// Whether a delivered press that timed out still keeps its receiving app marked.
    fn expired_tail(&self, now: i64) -> bool {
        self.expired
            && self.delivered
            && self
                .until
                .is_some_and(|until| now.saturating_sub(until) < EXPIRED_TAIL_MS)
    }

    /// A kept command as this reader is told of it.
    fn told_to(&self, readers: &LeftOut, agents: &HashSet<String>, command: Value) -> Value {
        let sender = self.source.as_ref().map(|source| source.agent_id.as_str());
        let reader = readers.writer();
        let is_own = sender.is_some_and(|id| !id.is_empty() && reader.as_deref() == Some(id));
        self.told(
            agents,
            screen::command_for(readers, is_own, public(command)),
        )
    }
}

impl Index {
    fn prune(&mut self, now: i64) -> Vec<(&'static str, String)> {
        let mut excess = self
            .0
            .iter()
            .filter(|e| !e.pending && !e.expired_tail(now))
            .count()
            .saturating_sub(HISTORY);
        let mut deletes = Vec::new();
        self.0.retain(|e| {
            if (e.pending && now.saturating_sub(e.created) < DAY) || e.expired_tail(now) {
                return true;
            }
            if !e.pending {
                if excess == 0 {
                    return true;
                }
                excess -= 1;
            }
            deletes.push((COMMANDS, e.id.clone()));
            false
        });
        deletes
    }

    async fn load(app: &App) -> Result<Self> {
        let mut index = read::<Self>(app, INDEX, "queue").await?.unwrap_or_default();
        let now = app.clock.now_ms();
        // What nobody did in time is over, and with it what was to be typed.
        let mut over = Vec::new();
        for entry in &mut index.0 {
            if entry.pending && entry.until.is_some_and(|until| until <= now) {
                entry.pending = false;
                entry.expired = true;
                let Some(mut command) = read::<Value>(app, COMMANDS, &entry.id).await? else {
                    continue;
                };
                command["status"] = json!("failed");
                command["error"] = json!("expired");
                let kept = screen::without_words(public(command));
                over.push(row(COMMANDS, &entry.id, &kept)?);
            }
        }
        if !over.is_empty()
            || index
                .0
                .iter()
                .any(|e| e.pending && now.saturating_sub(e.created) >= DAY)
        {
            index.commit(app, over).await?;
        }
        Ok(index)
    }

    async fn commit(&mut self, app: &App, mut rows: Vec<Row>) -> Result<()> {
        let deletes = self.prune(app.clock.now_ms());
        rows.push(row(INDEX, "queue", self)?);
        app.fleet
            .change_together(rows, deletes)
            .await
            .map_err(storage)
    }
}

/// The writer is held. The registration and outstanding work must move
/// together. Preserve delivery, wake narrowing and the original deadlines.
pub(super) async fn move_app(app: &App, device: &str, key: String, state: Row) -> Result<()> {
    let mut index = Index::load(app).await?;
    let now = app.clock.now_ms();
    for entry in &mut index.0 {
        if entry.device == device && (entry.pending || entry.draft || entry.expired_tail(now)) {
            entry.sign_in = Some(key.clone());
        }
    }
    index.commit(app, vec![state]).await
}

fn private_fields(action: &str) -> &'static [&'static str] {
    match action {
        "org.join" => &["link", "code"],
        name if name.starts_with("host.") => &["token", "pairing_code"],
        _ => &[],
    }
}

// The receiving device gets the original until it sends a receipt. The
// persisted terminal row, inspection and any waiter use the same view.
// A device can run ordinary commands without receiving credentials
// entrusted by the user to an earlier pairing. Its row says who paired it
// when it last reported. Its user may have said since that it is theirs.
fn waits_for_owner(app: &App, device: &Device, from_user: bool, command: &Value) -> bool {
    let is_theirs = |key: &String| crate::edge::paired_by_the_user(app, key);
    let by_an_agent = || device.paired_by_agent && !device.sign_in.as_ref().is_some_and(is_theirs);
    carries_private(command) && (!device.reported || from_user && by_an_agent())
}

fn carries_private(command: &Value) -> bool {
    private_fields(command["action"].as_str().unwrap_or_default())
        .iter()
        .any(|&key| !command["params"][key].is_null())
}

/// Whose chats an app keeps from the caller is for that app alone.
fn public(mut command: Value) -> Value {
    if let Some(command) = command.as_object_mut() {
        command.shift_remove("withheld");
    }
    let keys = private_fields(command["action"].as_str().unwrap_or_default());
    if !keys.is_empty() {
        for field in ["params", "result"] {
            if let Some(fields) = command.get_mut(field).and_then(Value::as_object_mut) {
                for &key in keys {
                    fields.remove(key);
                }
            }
        }
    }
    command
}

async fn record(app: &App, id: &str) -> Result<Value> {
    read(app, COMMANDS, id)
        .await?
        .ok_or_else(|| missing("unknown_command"))
}

pub(super) async fn command(app: &App, id: &str, readers: &LeftOut) -> Result<Value> {
    let _guard = app.client_control.writer.lock().await;
    let index = Index::load(app).await?;
    let entry = index.0.iter().find(|e| e.id == id);
    let entry = entry.ok_or_else(|| missing("unknown_command"))?;
    let command = record(app, id).await?;
    Ok(entry.told_to(readers, app.fleet.directory().names(), command))
}

pub(super) async fn history(
    app: &App,
    target: &str,
    limit: usize,
    pending: bool,
    readers: &LeftOut,
) -> Result<Value> {
    let _guard = app.client_control.writer.lock().await;
    let ids = devices(app, target).await?;
    let index = Index::load(app).await?;
    let mut entries = index.0;
    if !pending {
        entries.reverse();
    }
    let mut commands = Vec::new();
    for e in entries
        .into_iter()
        .filter(|e| {
            (!pending || e.pending)
                && (target == "all" || ids.iter().any(|d| d["device_id"] == e.device))
        })
        .take(limit)
    {
        let item = record(app, &e.id).await?;
        commands.push(e.told_to(readers, app.fleet.directory().names(), item));
    }
    Ok(json!({"commands":commands}))
}

fn composer_text(action: &str, params: &Value) -> bool {
    matches!(action, "composer.set" | "composer.append" | "composer.send")
        && params["text"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
}

fn active_chat(app: &App, state: &Value) -> Option<String> {
    let route = state["active_route"]
        .as_str()
        .and_then(|s| s.trim_start_matches('/').strip_prefix("chats/"));
    [
        state["active_chat"].as_str(),
        route,
        state["ui"]["active_chat"].as_str(),
    ]
    .into_iter()
    .flatten()
    .filter(|name| !name.trim().is_empty())
    .find_map(|s| app.anyone(s.trim()))
    .map(|m| m.record.agent_id.clone())
}

pub(super) async fn receipt(
    app: App,
    id: String,
    body: Value,
    sign_in: Option<String>,
    readers: LeftOut,
) -> Result<Value> {
    tokio::spawn(async move {
        let mut waiters = app.client_control.writer.lock().await;
        let mut index = Index::load(&app).await?;
        let entry = index
            .0
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(|| missing("unknown_command"))?;
        if body["device_id"] != entry.device
            || !matches!(body["status"].as_str(), Some("applied" | "failed"))
        {
            return Err(bad("invalid_receipt"));
        }
        // Decide from the pending command before removing its private fields.
        // Only the public view is returned or saved as the terminal row.
        let mut cmd = record(&app, &id).await?;
        if !entry.pending {
            // One that ended by itself has no receipt, whatever the app says that it did; a late
            // receipt from the receiving device still clears its expired attribution tail.
            if entry.expired {
                let registration = device(&app, &entry.device).await?;
                let bound = entry.sign_in.clone().or(registration.sign_in);
                if sign_in.is_none() || bound.is_some() && bound != sign_in {
                    return Err(ApiError::new(
                        StatusCode::FORBIDDEN,
                        "receipt requires the receiving device",
                    ));
                }
                entry.expired = false;
                index.commit(&app, vec![]).await?;
                return Err(ApiError::new(StatusCode::CONFLICT, "already_acknowledged"));
            }
            if cmd["status"] != body["status"] || cmd["error"] == "expired" {
                return Err(ApiError::new(StatusCode::CONFLICT, "already_acknowledged"));
            }
            let kept = entry.told_to(&readers, app.fleet.directory().names(), cmd);
            return Ok(json!({"ok":true,"command":kept}));
        }
        if !body["state"].is_null() && body["state"]["device_id"] != entry.device {
            return Err(bad("invalid_device_state"));
        }
        let registration = device(&app, &entry.device).await?;
        if waits_for_owner(&app, &registration, entry.source.is_none(), &cmd) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "This command is waiting for the user's pairing.",
            ));
        }
        let bound = entry.sign_in.clone().or(registration.sign_in);
        if sign_in.is_none() || bound.is_some() && bound != sign_in {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "receipt requires the receiving device",
            ));
        }
        let mut rows = Vec::new();
        if !body["state"].is_null() {
            rows.push(
                state_row(&app, &entry.device, body["state"].clone(), sign_in)
                    .await?
                    .1,
            );
        } else {
            let mut current = device(&app, &entry.device).await?;
            current.last_seen_ms = app.clock.now_ms();
            current.paired_by_agent = sign_in
                .as_deref()
                .is_some_and(|key| !key.is_empty() && !crate::edge::paired_by_the_user(&app, key));
            current.sign_in = sign_in;
            rows.push(row(DEVICES, &entry.device, &current)?);
        }
        // chat.open and a composer command can be queued before the app
        // reports either. Prefer the chat it actually used. Never rearm a
        // draft that was already sent during the command.
        if entry.source.is_some()
            && (entry.draft || entry.agent_id.is_none())
            && composer_text(cmd["action"].as_str().unwrap_or_default(), &cmd["params"])
            && let Some(chat) = active_chat(&app, &body["state"])
        {
            entry.agent_id = Some(chat);
            entry.draft = true;
        }
        entry.pending = false;
        for k in ["status", "result", "error"] {
            cmd[k] = body[k].clone();
        }
        cmd["applied_at_ms"] = json!(app.clock.now_ms());
        // What the page says goes to the one that waits for it, and is not kept.
        let answer = public(cmd);
        let kept = screen::without_words(answer.clone());
        rows.push(row(COMMANDS, &id, &kept)?);
        let agents = app.fleet.directory();
        let (answer, kept) = (
            entry.told(agents.names(), answer),
            entry.told_to(&readers, agents.names(), kept),
        );
        index.commit(&app, rows).await?;
        if let Some(tx) = waiters.remove(&id) {
            let _ = tx.send(answer);
        }
        Ok(json!({"ok":true,"command":kept}))
    })
    .await
    .map_err(storage)?
}

#[derive(Deserialize)]
pub(super) struct Dispatch {
    #[serde(skip)]
    pub source: Option<clarp_kernel::conversation::Sender>,
    pub target: String,
    pub action: String,
    #[serde(default = "empty")]
    pub params: Value,
    #[serde(default)]
    pub actor: String,
    #[serde(default)]
    pub wait_ms: u64,
    #[serde(default)]
    pub force: bool,
}

fn empty() -> Value {
    json!({})
}

type Pending = (Value, Option<oneshot::Receiver<Value>>);

async fn enqueue(
    app: App,
    request: Dispatch,
    rollback: bool,
    asked_for: bool,
    withheld: Option<Vec<String>>,
) -> Result<Vec<Pending>> {
    if request.action.trim().is_empty() || !request.params.is_object() {
        return Err(bad("invalid_command"));
    }
    let mut waiters = app.client_control.writer.lock().await;
    waiters.retain(|_, tx| !tx.is_closed());
    let targets = devices(&app, &request.target).await?;
    if targets.is_empty() {
        return Err(missing("unknown_device"));
    }
    // Validate the entire fanout against a single snapshot before any writes or events.
    if targets
        .iter()
        .any(|d| !schema::accepts(&d["state"], &request.action, request.force))
    {
        return Err(bad("unsupported_action"));
    }
    let mut index = Index::load(&app).await?;
    if index.0.iter().filter(|e| e.pending).count() + targets.len() > MAX_PENDING {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "client_control_queue_full",
        ));
    }
    let now = app.clock.now_ms();
    let window = match request.wait_ms {
        0 => WAIT_MS,
        wait => wait.min(WAIT_MS),
    };
    let until = screen::is_press(&request.action).then_some(now + window.cast_signed());
    let mut rows = Vec::new();
    let mut commands = Vec::new();
    for target in targets {
        let device = text(&target, "device_id")?;
        let params = if rollback {
            let settings = read::<Value>(&app, SNAPSHOTS, device)
                .await?
                .ok_or_else(|| missing("no_snapshot"))?;
            json!({"settings":settings})
        } else {
            request.params.clone()
        };
        let id = format!("ccmd-{}", crate::ids::hex(16));
        let mut command = json!({"command_id":id,"device_id":device,"action":request.action,
            "params":params,"actor":request.actor,"created_at_ms":now,"status":"pending",
            "result":null,"error":null,"applied_at_ms":null});
        if let Some(until) = until {
            command["expires_at_ms"] = json!(until);
        }
        // The app knows what is in front when it presses. The Host only hears of it later. A key
        // presses what is in front too.
        if let Some(chats) = &withheld
            && (until.is_some() || request.action == "keyboard.perform")
        {
            command["withheld"] = json!(chats);
        }
        let registration = super::device(&app, device).await?;
        let hold = waits_for_owner(&app, &registration, request.source.is_none(), &command);
        let sign_in = registration.sign_in;
        let connection = carries_private(&command);
        // Before an upgraded app reports its key, ordinary owner actions
        // keep the old live path. Credentials wait for authenticated fetch.
        let legacy = request.source.is_none() && sign_in.is_none() && !connection;
        let delivered = request.source.is_some()
            && sign_in
                .as_deref()
                .is_some_and(|id| attribution::connected(&app, id));
        let draft = composer_text(&request.action, &params);
        let agent_id = match request.action.as_str() {
            "agent.prompt" => params["session"]
                .as_str()
                .and_then(|s| app.anyone(s.trim()))
                .map(|m| m.record.agent_id.clone()),
            _ if draft => active_chat(&app, &target["state"]),
            _ => None,
        };
        let recipient = sign_in
            .clone()
            .filter(|_| (request.source.is_none() || delivered) && !hold);
        rows.push(row(COMMANDS, &id, &command)?);
        let entry = Entry {
            id: id.clone(),
            device: device.into(),
            created: now,
            pending: true,
            source: request.source.clone(),
            asked_for,
            sign_in,
            delivered,
            narrowed: false,
            draft: draft && agent_id.is_some() && request.source.is_some(),
            agent_id,
            until,
            expired: false,
        };
        let command = entry.told(app.fleet.directory().names(), command);
        commands.push((id, command, recipient, legacy));
        index.0.push(entry);
    }
    index.commit(&app, rows).await?;
    let mut pending = Vec::new();
    for (id, command, recipient, legacy) in commands {
        let rx = (request.wait_ms > 0).then(|| {
            let (tx, rx) = oneshot::channel();
            waiters.insert(id, tx);
            rx
        });
        // Reconnects consume /pending. Replaying a numbered event could reapply
        // an acknowledged action or retain a pairing secret beyond its lifetime.
        let mut event = json!({"type":"client_control.command"});
        for k in [
            "command_id",
            "device_id",
            "action",
            "params",
            "actor",
            "by_agent",
            "turn",
            "created_at_ms",
        ] {
            event[k] = command[k].clone();
        }
        for k in ["expires_at_ms", "withheld"] {
            if let Some(said) = command.get(k) {
                event[k] = said.clone();
            }
        }
        if let Some(key) = recipient {
            app.hub.app_command(event, now, key);
        } else if legacy {
            app.hub.ephemeral(event, now);
        }
        pending.push((public(command), rx));
    }
    if until.is_some() {
        // Also where nobody waits for it, and where whoever did has gone.
        drop(waiters);
        let app = app.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(window + 50)).await;
            let _guard = app.client_control.writer.lock().await;
            let _ = Index::load(&app).await;
        });
    }
    Ok(pending)
}

/// How a press ended that the app did not answer while the caller waited.
async fn ended(app: &App, command: Value, readers: &LeftOut) -> Result<Value> {
    if !command["action"].as_str().is_some_and(screen::is_press) {
        return Ok(command);
    }
    let id = text(&command, "command_id")?;
    self::command(app, id, readers).await
}

pub(super) async fn dispatch(
    app: App,
    request: Dispatch,
    rollback: bool,
    turn: Option<&str>,
    readers: &LeftOut,
) -> Result<Value> {
    if request.source.is_some()
        && matches!(
            request.action.as_str(),
            "decision.resolve" | "decision.dismiss"
        )
    {
        return crate::library::app_decision(&app, &request.action, &request.params, turn).await;
    }
    // By the time that the app fetches it the agent may be in another turn. Where nobody can say
    // whose turn this is, it is not the user's.
    let asked_for = crate::turn_identity::owners_turn(&app, turn).await;
    let asked_for = asked_for.unwrap_or(false);
    let wait = Duration::from_millis(request.wait_ms.min(WAIT_MS));
    let waits = !wait.is_zero();
    let withheld = readers.anything().then(|| {
        let agents = readers.agents();
        agents.iter().map(|m| m.record.session.clone()).collect()
    });
    let pending = tokio::spawn(enqueue(app.clone(), request, rollback, asked_for, withheld))
        .await
        .map_err(storage)??;
    let deadline = Instant::now() + wait;
    let app = &app;
    let commands =
        futures_util::future::join_all(pending.into_iter().map(|(cmd, rx)| async move {
            if let Some(rx) = rx
                && let Ok(Ok(mut receipt)) = timeout_at(deadline, rx).await
            {
                screen::answer_for(readers, &mut receipt);
                return Ok(receipt);
            }
            if waits {
                ended(app, cmd, readers).await
            } else {
                Ok(cmd)
            }
        }))
        .await;
    let commands = commands.into_iter().collect::<Result<Vec<_>>>()?;
    Ok(json!({"ok":true,"commands":commands}))
}

/// A pending read by the app delivers the commands, and only a later
/// read may narrow an already delivered command to its explicit target.
pub(super) async fn hand_out(app: &App, device_id: &str, key: String) -> Result<Value> {
    let _guard = app.client_control.writer.lock().await;
    let mut index = Index::load(app).await?;
    let mut device = device(app, device_id).await?;
    if device.sign_in.as_ref().is_some_and(|id| id != &key) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "pending requires the receiving device",
        ));
    }
    let mut rows = Vec::new();
    if device.sign_in.is_none() {
        device.paired_by_agent = !key.is_empty() && !crate::edge::paired_by_the_user(app, &key);
        device.sign_in = Some(key.clone());
        rows.push(row(DEVICES, device_id, &device)?);
    }
    let mut commands = Vec::new();
    let mut changed = false;
    for e in index
        .0
        .iter_mut()
        .filter(|e| e.pending && e.device == device_id)
    {
        let cmd = record(app, &e.id).await?;
        if waits_for_owner(app, &device, e.source.is_none(), &cmd) {
            continue;
        }
        if e.source.is_some() {
            if e.sign_in.as_ref().is_some_and(|id| id != &key) {
                continue;
            }
            if !e.delivered {
                e.sign_in = Some(key.clone());
                e.delivered = true;
                changed = true;
            } else if !e.narrowed
                && ((cmd["action"] == "agent.prompt" && e.agent_id.is_some())
                    || matches!(
                        cmd["action"].as_str(),
                        Some("decision.resolve" | "decision.dismiss")
                    ) && cmd["params"]["id"].is_string())
            {
                e.narrowed = true;
                changed = true;
            }
        }
        commands.push(e.told(app.fleet.directory().names(), cmd));
    }
    if changed || !rows.is_empty() {
        index.commit(app, rows).await?;
    }
    Ok(json!({"commands":commands}))
}

/// Snapshot at admission. A receipt for one command never changes another.
/// Commands without a receipt retain the queue's existing one-day expiry.
pub(super) async fn controls(app: &App, key: &str, path: &str) -> Result<attribution::Control> {
    let _guard = app.client_control.writer.lock().await;
    let index = Index::load(app).await?;
    let mut result = attribution::Control::default();
    if index
        .0
        .iter()
        .any(|e| e.draft && e.delivered && e.sign_in.as_deref() == Some(key))
    {
        result.key = Some(key.to_owned());
    }
    let now = app.clock.now_ms();
    for entry in index.0.iter().rev() {
        let Some(sender) = &entry.source else {
            continue;
        };
        if (!entry.pending && !entry.expired_tail(now))
            || !entry.delivered
            || entry.sign_in.as_deref() != Some(key)
        {
            continue;
        }
        let cmd = record(app, &entry.id).await?;
        if entry.narrowed
            && entry.agent_id.is_none()
            && let Some(id) = cmd["params"]["id"].as_str()
            && path
                .strip_prefix("/decisions/")
                .and_then(|p| p.split('/').next())
                != Some(id)
        {
            continue;
        }
        let chat = entry.narrowed.then(|| entry.agent_id.clone()).flatten();
        result.all |= chat.is_none();
        let supplied = match cmd["action"].as_str() {
            Some("agent.prompt") => cmd["params"]["prompt"].as_str(),
            Some("composer.set" | "composer.send" | "composer.append") => {
                cmd["params"]["text"].as_str()
            }
            _ => None,
        };
        result.commands.push((
            entry.agent_id.clone(),
            sender.clone(),
            supplied.map(str::to_owned),
        ));
    }
    Ok(result)
}

/// A completed pointer or keyboard command has no draft. A composer
/// draft can only be consumed by matching words for its original agent.
pub(super) async fn take_draft(
    app: &App,
    key: &str,
    target: &str,
    words: &str,
) -> Result<(bool, Option<clarp_kernel::conversation::Sender>)> {
    let _guard = app.client_control.writer.lock().await;
    let mut index = Index::load(app).await?;
    let mut found = None;
    let mut matched = false;
    for entry in index.0.iter_mut().rev().filter(|e| {
        e.draft
            && e.delivered
            && e.sign_in.as_deref() == Some(key)
            && e.agent_id.as_deref() == Some(target)
    }) {
        let command = record(app, &entry.id).await?;
        let Some(draft) = command["params"]["text"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if words.contains(draft) {
            entry.draft = false;
            matched = true;
            if draft == words.trim() && found.is_none() {
                found = entry.source.clone();
            }
        }
    }
    if matched {
        index.commit(app, vec![]).await?;
    }
    Ok((matched, found))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_command_from_before_its_sender_was_kept_is_somebodys_but_not_the_users() {
        let told = |kept: Value, actor: &str| {
            let entry: Entry = serde_json::from_value(kept).unwrap();
            let told = entry.told(&HashSet::from(["Cedar".into()]), json!({"actor": actor}));
            (told["by_agent"].clone(), told["turn"].clone())
        };
        let old = json!({"id": "c", "device": "d", "created": 1, "pending": true});
        let script = clarp_kernel::conversation::SCRIPT_AUTHOR;
        let long = "n".repeat(90);
        for (actor, by) in [
            ("", script),
            ("user", script),
            ("nightly", "nightly"),
            // It goes by no agent's name, and by none that an organization would not take.
            ("cedar", script),
            ("nightly\nrun", "nightly run"),
            (&long, &long[..80]),
        ] {
            assert_eq!(told(old.clone(), actor), (json!(by), json!("person")));
        }
        // One that kept its sender, and not yet whether the user had asked for it.
        let mut kept = old;
        kept["source"] = json!({"session": "aster", "name": "Aster", "agent_id": "a1"});
        assert_eq!(
            told(kept.clone(), "user"),
            (json!("Aster"), json!("person"))
        );
        kept["source"] = Value::Null;
        assert_eq!(told(kept, "nightly"), (Value::Null, Value::Null));
    }

    #[test]
    fn expiry_and_history_never_evict_live_pending() {
        let mut index = Index(
            (0..HISTORY + 4)
                .map(|i| Entry {
                    id: i.to_string(),
                    device: "d".into(),
                    created: i as i64,
                    pending: i < 2,
                    source: None,
                    asked_for: false,
                    sign_in: None,
                    delivered: false,
                    narrowed: false,
                    draft: false,
                    agent_id: None,
                    until: None,
                    expired: false,
                })
                .collect(),
        );
        assert_eq!(
            index.prune(DAY),
            vec![
                (COMMANDS, "0".into()),
                (COMMANDS, "2".into()),
                (COMMANDS, "3".into())
            ]
        );
        assert_eq!(index.0.len(), HISTORY + 1);
        assert_eq!(index.0[0].id, "1");
    }

    #[test]
    fn prune_keeps_delivered_expired_tail_out_of_history_cap_until_tail_ends() {
        let mut entries: Vec<Entry> = (0..HISTORY + 4)
            .map(|i| Entry {
                id: format!("done-{i}"),
                device: "d".into(),
                created: i as i64,
                pending: false,
                source: None,
                asked_for: false,
                sign_in: None,
                delivered: false,
                narrowed: false,
                draft: false,
                agent_id: None,
                until: None,
                expired: false,
            })
            .collect();
        entries.insert(
            0,
            Entry {
                id: "tail".into(),
                device: "d".into(),
                created: 1_000,
                pending: false,
                source: unknown_source(),
                asked_for: false,
                sign_in: Some("k".into()),
                delivered: true,
                narrowed: false,
                draft: false,
                agent_id: None,
                until: Some(1_300),
                expired: true,
            },
        );
        let mut index = Index(entries);
        let kept_deletes = index.prune(1_300 + EXPIRED_TAIL_MS - 1);
        assert!(!kept_deletes.iter().any(|(_, id)| id == "tail"));
        assert!(index.0.iter().any(|e| e.id == "tail"));
        // Once the tail elapses, the next overflow evicts it normally.
        index.0.push(Entry {
            id: "extra".into(),
            device: "d".into(),
            created: 2_000,
            pending: false,
            source: None,
            asked_for: false,
            sign_in: None,
            delivered: false,
            narrowed: false,
            draft: false,
            agent_id: None,
            until: None,
            expired: false,
        });
        let dropped = index.prune(1_300 + EXPIRED_TAIL_MS);
        assert!(dropped.iter().any(|(_, id)| id == "tail"));
        assert!(!index.0.iter().any(|e| e.id == "tail"));
    }
}
