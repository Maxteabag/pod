//! The janitor's conversation is separate from reviews. Each interval is
//! a fresh reading scoped to the installed grants. Only its validated result changes the durable book.
use super::*;
use crate::{
    features::janitor_defaults::{Tier, resolve},
    fleet::Member,
    once::Reader,
    proactive,
};
use clarp_actor::conversation::Which;
use clarp_kernel::conversation::Entry;
use std::{collections::BTreeSet, sync::Arc, time::Duration};

#[derive(Clone, Serialize, Deserialize)]
struct Source {
    agent: String,
    conversation: String,
    message: String,
    #[serde(default)]
    human: bool,
    #[serde(default)]
    excerpt: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Wake {
    pub(crate) id: String,
    pub(crate) due_ms: i64,
    pub(crate) note: String,
    source: Source,
    #[serde(default)]
    held: bool,
    reference: String,
    #[serde(default)]
    requested: bool,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Unreviewed {
    #[serde(default)]
    last_ms: Option<i64>,
    #[serde(default)]
    git: BTreeMap<String, i64>,
    cursors: BTreeMap<String, u64>,
    pieces: BTreeMap<String, (u64, usize)>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Memory {
    cursors: BTreeMap<String, u64>,
    pub(super) notebook: String,
    #[serde(default, skip_serializing_if = "dashboard::Review::empty")]
    pub(super) review: dashboard::Review,
    #[serde(default)]
    pub(super) times: BTreeMap<String, i64>,
    #[serde(default)]
    pub(super) shortened: bool,
    #[serde(default)]
    pub(super) rebuild: bool,
    #[serde(default)]
    pub(super) reached: Option<i64>,
    #[serde(default)]
    built_ms: Option<i64>,
    #[serde(default)]
    heads: Option<BTreeMap<String, u64>>,
    #[serde(default)]
    pub(super) skipped_through: Option<i64>,
    #[serde(skip)]
    batch_end: Option<i64>,
    #[serde(default)]
    reopened: BTreeMap<String, i64>,
    #[serde(default)]
    git: BTreeMap<String, i64>,
    #[serde(default)]
    withheld_notebooks: Vec<String>,
    sources: BTreeMap<String, Source>,
    pub(super) wakes: BTreeMap<String, Wake>,
    closed: BTreeSet<String>,
    legacy: Value,
    pub(super) imported: bool,
    #[serde(default)]
    import_pause: Option<(i64, i64)>,
    #[serde(default)]
    read_after: BTreeMap<String, (u64, i64)>,
    #[serde(default)]
    pieces: BTreeMap<String, (u64, usize)>,
    #[serde(default)]
    refusals: Vec<Value>,
    #[serde(skip)]
    more: bool,
    #[serde(skip)]
    idle: bool,
    #[serde(default)]
    retry_refusals: bool,
    #[serde(default)]
    unreviewed: Option<Unreviewed>,
    #[serde(skip)]
    invalid_plan: bool,
}
fn eligible(app: &App, m: &Member, options: &BTreeMap<String, Value>) -> bool {
    proactive::eligible(&m.record)
        && m.agent.view().status.moved.is_none()
        && retained(m, options)
        && app
            .lockdown
            .blocked_for_session(app.clock.now_ms(), &m.record.session)
            .is_none()
}
fn retained(m: &Member, options: &BTreeMap<String, Value>) -> bool {
    let r = &m.record;
    !r.kept_apart() && r.speaks_to_cloud() && !excluded(m, options)
}
fn excluded(m: &Member, options: &BTreeMap<String, Value>) -> bool {
    let r = &m.record;
    options
        .get("excluded_chats")
        .and_then(Value::as_array)
        .is_some_and(|ids| {
            ids.iter()
                .any(|id| id == &r.agent_id || id == &r.conversation_id)
        })
}
fn chats(app: &App, options: &BTreeMap<String, Value>) -> Vec<Arc<Member>> {
    app.fleet
        .directory()
        .members
        .iter()
        .filter(|m| eligible(app, m, options))
        .cloned()
        .collect()
}
impl Memory {
    pub(super) fn links(&self, app: &App) -> BTreeMap<String, String> {
        let directory = app.fleet.directory();
        self.sources
            .iter()
            .filter(|(_, s)| !s.message.is_empty())
            .filter_map(|(k, s)| {
                let m = directory.member_by_id(&s.agent)?;
                Some((k.clone(), m.record.session.clone()))
            })
            .collect()
    }
    pub(super) fn list(&self) -> Value {
        let mut rows = Vec::new();
        for (key, w) in &self.wakes {
            rows.push(if w.held {
                json!({"key":key,"due_ms":w.due_ms,"held":true,"reason":"Waiting for access to this chat"})
            } else {
                json!({"key":key,"due_ms":w.due_ms,"agent_id":w.source.agent,
                       "message_id":w.source.message,"reference":w.reference,"note":w.note,"requested":w.requested})
            });
        }
        Value::Array(rows)
    }
    pub(super) fn cancel(&mut self, key: &str) -> Result<()> {
        self.wakes.remove(key).ok_or_else(missing)?;
        self.closed.insert(key.to_owned());
        Ok(())
    }
    pub(super) fn held_count(&self) -> usize {
        self.withheld_notebooks.len()
    }
    pub(super) fn finish_import(&mut self, now: i64) {
        if let Some((_, end)) = &mut self.import_pause {
            *end = now;
        }
    }
    pub(super) fn baseline(&mut self, app: &App, options: &BTreeMap<String, Value>, now: i64) {
        self.narrow(app, options);
        self.unreviewed = None;
        self.pieces.clear();
        self.import_pause = None;
        self.read_after.clear();
        for m in chats(app, options) {
            let id = &m.record.conversation_id;
            let head = m.agent.view().status.head_revision;
            self.cursors.insert(id.clone(), head);
            self.read_after.insert(id.clone(), (head, now));
        }
    }
    pub(super) fn readmitted(
        &mut self,
        app: &App,
        previous: &BTreeMap<String, Value>,
        options: &BTreeMap<String, Value>,
    ) {
        for m in &app.fleet.directory().members {
            if !excluded(m, previous) || excluded(m, options) {
                continue;
            }
            let conversation = &m.record.conversation_id;
            let head = m.agent.view().status.head_revision;
            self.reopened
                .insert(m.record.agent_id.clone(), app.clock.now_ms());
            self.cursors.insert(conversation.clone(), head);
            self.read_after
                .insert(conversation.clone(), (head, app.clock.now_ms()));
            self.unreviewed = None;
        }
    }

    pub(super) fn narrow(&mut self, app: &App, options: &BTreeMap<String, Value>) {
        let directory = app.fleet.directory();
        for m in &directory.members {
            if !retained(m, options) {
                self.pieces.remove(&m.record.conversation_id);
            }
        }
        let permitted = |id: &str| {
            directory
                .member_by_id(id)
                .is_some_and(|m| eligible(app, m, options))
        };
        for w in self.wakes.values_mut() {
            w.held = !permitted(&w.source.agent);
        }
        let retained_source = |s: &Source| {
            directory
                .member_by_id(&s.agent)
                .is_none_or(|m| retained(m, options))
        };
        if self.sources.values().any(|s| !retained_source(s)) {
            if !self.notebook.is_empty() {
                self.withheld_notebooks
                    .push(std::mem::take(&mut self.notebook));
            }
            self.sources.retain(|_, s| retained_source(s));
        }
    }

    pub(super) fn export(&self, app: &App, since: i64) -> Value {
        let mut cursors = BTreeMap::new();
        for m in &app.fleet.directory().members {
            if let Some(value) = self.cursors.get(&m.record.conversation_id) {
                cursors.insert(m.record.session.clone(), *value);
            }
        }
        json!({"notebook":self.notebook,"withheld_notebooks":self.withheld_notebooks,
            "state":{"since_ms":since,"cursors":cursors,"timers":self.legacy,"pending":null},
            "conversation_cursors":self.cursors,"pending_wakes":self.wakes,"closed":self.closed,"refusals":self.refusals})
    }
    pub(super) fn release(&mut self, index: usize, approved: &str) -> Result<()> {
        if index >= self.withheld_notebooks.len() {
            return Err(missing());
        }
        self.withheld_notebooks.remove(index);
        if !self.notebook.is_empty() {
            self.notebook.push('\n');
        }
        self.notebook.push_str(approved);
        Ok(())
    }
    pub(super) fn import(
        &mut self,
        app: &App,
        options: &BTreeMap<String, Value>,
        v: &Value,
    ) -> Result<()> {
        if v["paused"] != true || v["allowed_only"] != true {
            return Err(bad("confirm_paused_and_scope"));
        }
        let state = &v["state"];
        if !state["since_ms"]
            .as_i64()
            .is_some_and(|ms| ms > 0 && ms <= app.clock.now_ms())
        {
            return Err(bad("A committed since_ms timestamp is required"));
        }
        self.narrow(app, options);
        self.legacy = json!({});
        for (session, rev) in state["cursors"].as_object().ok_or_else(|| bad("cursors"))? {
            let Some(m) = app.member(session).filter(|m| eligible(app, m, options)) else {
                continue;
            };
            let r = &m.record;
            self.cursors.insert(
                r.conversation_id.clone(),
                rev.as_u64().ok_or_else(|| bad("cursor"))?,
            );
            self.sources.insert(
                format!("legacy-{}", r.agent_id),
                Source {
                    agent: r.agent_id.clone(),
                    conversation: r.conversation_id.clone(),
                    message: String::new(),
                    human: false,
                    excerpt: String::new(),
                },
            );
        }
        self.notebook = v["notebook"]
            .as_str()
            .ok_or_else(|| bad("notebook"))?
            .to_owned();
        for (key, timer) in state["timers"].as_object().ok_or_else(|| bad("timers"))? {
            self.closed.insert(key.clone());
            if timer["to"]
                .as_str()
                .and_then(|id| app.member(id))
                .is_some_and(|m| eligible(app, &m, options))
            {
                let at = timer["at"]
                    .as_str()
                    .ok_or_else(|| bad("Missing legacy deadline"))?;
                let due = legacy_ms(at).ok_or_else(|| bad("Invalid legacy deadline"))?;
                if due > app.clock.now_ms() {
                    self.legacy[key] = timer.clone();
                }
            }
        }
        for m in chats(app, options) {
            self.cursors
                .entry(m.record.conversation_id.clone())
                .or_insert_with(|| m.agent.view().status.head_revision);
        }
        self.import_pause = Some((app.clock.now_ms(), i64::MAX));
        self.imported = true;
        Ok(())
    }
}
fn legacy_ms(at: &str) -> Option<i64> {
    if let Ok(t) = at.parse::<jiff::Timestamp>() {
        return Some(t.as_millisecond());
    }
    jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M", at)
        .ok()?
        .to_zoned(jiff::tz::TimeZone::system())
        .ok()
        .map(|v| v.timestamp().as_millisecond())
}
fn quiet(app: &App, ms: i64) -> bool {
    let settings = proactive::Settings::of(&app.fleet.directory());
    jiff::Timestamp::from_millisecond(ms)
        .map(|at| settings.quiet_at(at.to_zoned(jiff::tz::TimeZone::system()).hour() as u8))
        .unwrap_or(true)
}
pub(super) fn allowed(app: &App, s: &Installed) -> bool {
    app.governing(None).unready().is_none()
        && s.memory.sources.iter().all(|(key, source)| {
            app.fleet
                .directory()
                .member_by_id(&source.agent)
                .is_none_or(|m| {
                    retained(m, &s.options)
                        && (s.memory.times.is_empty() || history::visible(app, m, s, key))
                        && app
                            .lockdown
                            .blocked_for_session(app.clock.now_ms(), &m.record.session)
                            .is_none()
                })
        })
}

async fn collect(app: &App, s: &mut Installed) -> Result<Vec<Value>> {
    s.memory.narrow(app, &s.options);
    let lockdown = app.lockdown.clone();
    let since = s.since;
    let periods = tokio::task::spawn_blocking(move || lockdown.review_periods(since))
        .await
        .map_err(store::disk)?
        .map_err(store::disk)?;
    let mut messages = Vec::new();
    // Page the untrusted transcript without discarding a long individual message.
    let mut remaining = 64 * 1024usize;
    for m in chats(app, &s.options) {
        let r = &m.record;
        let cursor = s
            .memory
            .cursors
            .entry(r.conversation_id.clone())
            .or_default();
        let (mut floor, from) = s
            .memory
            .read_after
            .get(&r.conversation_id)
            .copied()
            .unwrap_or_default();
        let since = s
            .since
            .max(from)
            .max(r.plugin_read_from_ms.unwrap_or_default());
        if let Some((conversation, after)) = &r.plugin_read_after
            && conversation == &r.conversation_id
        {
            floor = floor.max(*after);
        }
        *cursor = (*cursor).max(floor);
        let head = m.agent.view().status.head_revision;
        while *cursor < head {
            let page = m
                .agent
                .after(*cursor, 500, Which::Review)
                .await
                .map_err(store::disk)?;
            let before = *cursor;
            let through = page.latest_revision.min(head);
            let mut draft = false;
            for row in page.entries {
                if row.revision > head {
                    continue;
                }
                if row.live {
                    draft = true;
                    // Leave a draft for the next sweep without starving other chats.
                    break;
                }
                let previous = *cursor;
                *cursor = (*cursor).max(row.revision);
                let Some((prompt, sent)) = row.prompt else {
                    continue;
                };
                let hidden = |(position, at): (u64, i64)| {
                    position <= floor
                        || at < since
                        || s.memory
                            .import_pause
                            .is_some_and(|(start, end)| (start..end).contains(&at))
                        || periods.iter().any(|w| w.blocks(&r.session, at))
                };
                if hidden((prompt, sent))
                    || row.joined_prompts.iter().copied().any(hidden)
                    || row.ts_ms < since
                    || row.coordination.is_some()
                    || periods.iter().any(|w| w.blocks(&r.session, row.ts_ms))
                {
                    continue;
                }
                let (message, text, role) = match row.entry {
                    Entry::Message(v)
                        if v.sender.is_none() && !v.unminted && v.origin.is_users_words() =>
                    {
                        (v.id, v.text, "user")
                    }
                    Entry::Reply(v) if v.origin.is_user_send() => (v.id, v.text, "agent"),
                    _ => continue,
                };
                let offset = s
                    .memory
                    .pieces
                    .get(&r.conversation_id)
                    .filter(|(rev, _)| *rev == row.revision)
                    .map_or(0, |(_, n)| *n);
                let end =
                    text.floor_char_boundary(text.len().min(offset.saturating_add(remaining)));
                if end <= offset && !text.is_empty() {
                    *cursor = previous;
                    s.memory.more = true;
                    return Ok(messages);
                }
                let part = text
                    .get(offset..end)
                    .ok_or_else(|| bad("The source message changed during review"))?;
                let reference = crate::ids::hex(12);
                s.memory.sources.insert(
                    reference.clone(),
                    Source {
                        agent: r.agent_id.clone(),
                        conversation: r.conversation_id.clone(),
                        message,
                        human: role == "user",
                        excerpt: part.chars().take(140).collect(),
                    },
                );
                messages.push(json!({"reference":reference,"chat":r.session,"role":role,"at_ms":row.ts_ms,"text":part,"continued":offset>0,"more":end<text.len()}));
                if end < text.len() {
                    s.memory
                        .pieces
                        .insert(r.conversation_id.clone(), (row.revision, end));
                    *cursor = previous;
                    s.memory.more = true;
                    return Ok(messages);
                }
                s.memory.pieces.remove(&r.conversation_id);
                remaining = remaining.saturating_sub(part.len() + 256);
                if remaining == 0 {
                    s.memory.more = true;
                    return Ok(messages);
                }
            }
            if draft {
                break;
            }
            *cursor = through;
            if !page.has_more {
                *cursor = head;
                break;
            }
            if *cursor == before {
                return Err(conflict());
            }
        }
    }
    Ok(messages)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    notebook: String,
    schedule: Vec<Value>,
    cancel: Vec<Value>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    key: String,
    reference: String,
    at: String,
    note: String,
    #[serde(default)]
    requested: bool,
}
const SCHEMA: &str = include_str!("result.json");
const BOUNDARY: &str = include_str!("boundary.txt");

fn propose(
    app: &App,
    s: &mut Installed,
    b: &Bundle,
    p: Proposal,
    keys: &mut BTreeSet<String>,
) -> Result<()> {
    let source = s
        .memory
        .sources
        .get(&p.reference)
        .filter(|v| !v.message.is_empty())
        .ok_or_else(|| bad("Unknown source reference"))?
        .clone();
    let due_ms =
        p.at.parse::<jiff::Timestamp>()
            .map_err(|_| bad("A time with UTC offset is required"))?
            .as_millisecond();
    if b.package.access.wake.is_empty() {
        return Err(bad("No permission to wake agents"));
    }
    if p.key.is_empty()
        || !p
            .key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        || p.note.trim().is_empty()
    {
        return Err(bad("Supply a valid key and a note"));
    }
    if s.memory.closed.contains(&p.key)
        || s.memory.wakes.get(&p.key).is_some_and(|w| w.held)
        || keys.contains(&p.key)
    {
        return Err(bad("Key already closed, held or used"));
    }
    if due_ms <= app.clock.now_ms() {
        return Err(bad("The requested time has passed"));
    }
    if p.requested && !source.human {
        return Err(bad("An explicit reminder must cite the person's message"));
    }
    let member = app
        .fleet
        .directory()
        .member_by_id(&source.agent)
        .cloned()
        .ok_or_else(missing)?;
    if s.memory.legacy.as_object().is_some_and(|map| {
        map.values().any(|v| {
            v["to"] == member.record.session
                && v["at"]
                    .as_str()
                    .and_then(legacy_ms)
                    .is_some_and(|ms| ms.div_euclid(60000) == due_ms.div_euclid(60000))
        })
    }) {
        return Err(bad("An original timer already owns this chat and time"));
    }
    keys.insert(p.key.clone());
    s.memory.wakes.insert(
        p.key,
        Wake {
            id: format!("plugin-{}-{}", b.package.id, crate::ids::hex(16)),
            due_ms,
            note: p.note,
            source,
            held: false,
            reference: p.reference,
            requested: p.requested,
        },
    );
    Ok(())
}
fn apply(app: &App, s: &mut Installed, b: &Bundle, plan: Plan) -> Result<()> {
    let mut keys = BTreeSet::new();
    s.memory.refusals.clear();
    for key in plan.cancel {
        if let Some(k) = key.as_str()
            && s.memory.cancel(k).is_ok()
        {
            keys.insert(k.to_owned());
        } else {
            s.memory.refusals.push(
                json!({"key":key,"reason":"Not pending here. Original timers run independently."}),
            );
        }
    }
    for item in plan.schedule {
        let result = serde_json::from_value(item.clone())
            .map_err(|_| bad("Invalid wake fields"))
            .and_then(|p| propose(app, s, b, p, &mut keys));
        if let Err(e) = result {
            s.memory
                .refusals
                .push(json!({"key":item["key"],"reason":e.message()}));
        }
    }
    // The reader keeps the references it still needs verbatim. Keep the
    // provenance of each conversation while dropping superseded references.
    let mut provenance = BTreeMap::new();
    for (key, source) in &s.memory.sources {
        if let Some(&at) = s.memory.times.get(key) {
            s.memory
                .times
                .entry(format!("origin-{}", source.conversation))
                .and_modify(|t| *t = (*t).max(at))
                .or_insert(at);
        }
        provenance.insert(
            format!("origin-{}", source.conversation),
            Source {
                agent: source.agent.clone(),
                conversation: source.conversation.clone(),
                message: String::new(),
                human: false,
                excerpt: String::new(),
            },
        );
    }
    s.memory.sources.retain(|reference, source| {
        !source.message.is_empty()
            && (plan.notebook.contains(reference)
                || s.memory
                    .wakes
                    .values()
                    .any(|w| w.source.message == source.message && w.source.agent == source.agent))
    });
    s.memory.sources.extend(provenance);
    s.memory
        .times
        .retain(|key, _| s.memory.sources.contains_key(key));
    s.memory.notebook = plan.notebook;
    s.memory.imported = false;

    Ok(())
}
async fn review_once(
    app: &App,
    s: &mut Installed,
    b: &Bundle,
    window: Option<history::Window>,
) -> Result<()> {
    let rolling = !b.package.dashboards.is_empty();
    let (messages, commits) = match window {
        Some(window) => (window.messages, window.commits),
        None => (collect(app, s).await?, Vec::new()),
    };
    if let Some(legacy) = s.memory.legacy.as_object_mut() {
        legacy.retain(|_, v| {
            v["at"]
                .as_str()
                .and_then(legacy_ms)
                .is_some_and(|ms| ms > app.clock.now_ms())
        });
    }
    if !rolling && messages.is_empty() && !s.memory.imported && !s.memory.retry_refusals {
        s.memory.idle = true;
        return Ok(());
    }
    let runtime = resolve(app, Tier::Deep, &s.backend, &s.model, &s.effort);
    app.routing_of(None)
        .selection(&runtime.backend, &runtime.model)
        .map_err(|_| bad("This Host requires a managed model profile"))?;
    let reader = Reader::of(&runtime.backend, None)
        .await
        .map_err(|_| bad("The selected model has no compatible reader"))?;
    let key = b.package.id.clone();
    let current = access(app, move |_, db| load(db, &key)).await?;
    if !current.enabled
        || current.revision != s.revision
        || !(reader.is_bare() || rolling && runtime.backend == "agy-acp")
        || !allowed(app, s)
    {
        return Err(bad("The reader lacks isolation or chat access changed"));
    }
    let hours = proactive::Settings::of(&app.fleet.directory());
    let settings = options::present(&b.package.janitors[0].options, &json!(s.options))
        .into_iter()
        .filter(|o| o["type"] != "chat_exclusions")
        .collect::<Vec<_>>();
    let pending = s.memory.list();
    let legacy: BTreeMap<_, _> = s
        .memory
        .legacy
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, v)| {
            v["to"]
                .as_str()
                .and_then(|name| app.member(name))
                .is_some_and(|m| eligible(app, &m, &s.options))
        })
        .map(|(k, v)| (k, json!({"at":v["at"],"chat":v["to"],"note":v["text"]})))
        .collect();
    let mut input = json!({
        "now":proactive::local_now(app).to_string(), "web":b.package.access.web,
        "quiet_start":hours.quiet_start, "quiet_end":hours.quiet_end, "settings":settings,
        "messages":messages, "notebook":s.memory.notebook,
        "pending":pending.as_array().into_iter().flatten().filter(|v|v["held"]!=true).collect::<Vec<_>>(),
        "closed":s.memory.closed, "legacy":legacy,"refusals":s.memory.refusals
    });
    if rolling {
        input["commits"] = json!(commits);
        input["history_shortened"] = json!(s.memory.shortened);
        input["history_since_ms"] = json!(s.since);
        input["more_activity"] = json!(s.memory.more);
    }
    if let Some(page) = &s.page {
        input["dashboard_state"] = page.state_since(s.since);
    }
    let reading = clarp_backend::Reading {
        instructions: format!("{}\n{BOUNDARY}", s.instructions(b)),
        asked: String::new(),
        schema: SCHEMA.into(),
        model: (!runtime.model.is_empty()).then_some(runtime.model),
        effort: (!runtime.effort.is_empty()).then_some(runtime.effort),
        read_dir: None,
    };
    pages::complete(app, s, b, &reader, input, reading).await
}

mod dispatch;
mod history;
mod pages;
pub(crate) use dispatch::{due, start};
