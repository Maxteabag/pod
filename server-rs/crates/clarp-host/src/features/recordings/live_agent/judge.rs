//! What the user wants done, read by two models while they speak.
//!
//! One listens ([`wakes`]): it is asked at every word and says only whether the other should look.
//! The other ([`read`]) says what is done. Both are given the whole stream and everything that
//! could be acted on, and their answers are taken as they are or not at all. Nothing here looks at
//! the words. The one that listens is the owner's Fast Janitor Default and the one that acts their
//! Deep one, unless they chose otherwise in the settings of the Recordings module.
//!
//! The one that acts is kept in a [`Conversation`] while the recording runs, where its tool can do
//! that: it reads everything once and is then told what is new, which takes it about a second.
//! Asked anew, a tool starts and reads all of it again each time.
use super::act;
use super::book::{Action, Live, Segment};
use crate::bound_privacy::{LeftOut, Reader};
use crate::edge::App;
use crate::features::janitor_defaults::{self, Tier};
use crate::once::Open;
use crate::voice::barge_in_arbiter::{ArbiterRuntime, resolve_arbiter_runtime};
use clarp_backend::Reading;
use clarp_kernel::artifacts::Artifact;
use clarp_protocol::module_policy::{DefaultTier, JanitorConfig};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// How long an answer is waited for. The words are judged again with those of the next pause.
const WITHIN: Duration = Duration::from_secs(45);

/// The reason comes last: it says why the model decided as it did, and takes no part in that.
const SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["actions","reason"],"properties":{"actions":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["do","params_json","segment","because","chip","ask_first"],"properties":{"do":{"type":"string"},"params_json":{"type":"string"},"segment":{"type":["integer","null"]},"because":{"type":"string"},"chip":{"type":"string"},"ask_first":{"type":"boolean"}}}},"reason":{"type":"string"}}}"#;

/// How long the one that listens is waited for. Without its answer the other is asked.
const LISTENS_WITHIN: Duration = Duration::from_secs(20);

const LISTENS: &str = r#"{"type":"object","additionalProperties":false,"required":["reason","wake"],"properties":{"reason":{"type":"string"},"wake":{"type":"boolean"}}}"#;

/// What the phone says with a pause, beside its words.
#[derive(Default)]
pub(super) struct Moment {
    /// Words the speech engine may still change, as it has them now.
    pub unsettled: String,
    pub now: Value,
}

#[derive(Debug, PartialEq, Deserialize)]
struct Said {
    #[serde(rename = "do")]
    what: String,
    params_json: String,
    segment: Option<u32>,
    because: String,
    chip: String,
    ask_first: bool,
}

#[derive(Deserialize)]
struct Verdict {
    /// Shown to the user and acted on by nobody: an answer without one still counts.
    reason: Option<String>,
    actions: Vec<Said>,
}

#[derive(Debug, PartialEq)]
pub(super) struct Wanted {
    pub what: String,
    pub params: Value,
    pub segment: Option<u32>,
    pub because: String,
    pub chip: String,
    pub ask_first: bool,
}

/// What the model that acts made of the words.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Judgment {
    pub wanted: Vec<Wanted>,
    /// Why, in its own words.
    pub reason: String,
}

/// The model's answer, whole or not at all.
fn verdict(raw: &str) -> Result<Judgment, String> {
    let object = clarp_kernel::router::extract_json(raw)?;
    let verdict: Verdict = serde_json::from_value(Value::Object(object))
        .map_err(|why| format!("not the answer that was asked for: {why}"))?;
    let reason = verdict.reason.unwrap_or_default();
    let wanted = verdict.actions.into_iter().map(|said| {
        let params: Value = serde_json::from_str(&said.params_json)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| format!("the parameters of {:?} are no object", said.what))?;
        Ok(Wanted {
            what: said.what,
            params,
            segment: said.segment,
            because: said.because,
            chip: said.chip,
            ask_first: said.ask_first,
        })
    });
    Ok(Judgment {
        wanted: wanted.collect::<Result<_, String>>()?,
        reason,
    })
}

/// What the model that listens made of the words.
#[derive(Debug, PartialEq)]
pub(super) struct Heard {
    pub wake: bool,
    /// Why, in its own words.
    pub reason: String,
}

fn heard(raw: &str) -> Result<Heard, String> {
    #[derive(Deserialize)]
    struct Said {
        reason: Option<String>,
        wake: bool,
    }
    let object = clarp_kernel::router::extract_json(raw)?;
    let said: Said = serde_json::from_value(Value::Object(object))
        .map_err(|why| format!("not the answer that was asked for: {why}"))?;
    Ok(Heard {
        wake: said.wake,
        reason: said.reason.unwrap_or_default(),
    })
}

/// What a janitor of the settings runs on.
pub(super) fn runtime(app: &App, config: &JanitorConfig) -> Result<ArbiterRuntime, String> {
    let tier = match config.default_tier {
        Some(DefaultTier::Fast) => Tier::Fast,
        Some(DefaultTier::Deep) | None => Tier::Deep,
    };
    let set = janitor_defaults::read(app, tier);
    let resolved = janitor_defaults::resolve(app, tier, "", &config.model, &config.effort);
    resolve_arbiter_runtime(None, &set, &resolved)
        .map_err(|_| "no tool on this computer can read it".to_owned())
}

/// A recording at one moment, as a model is shown it.
pub(super) struct View<'a> {
    pub live: &'a Live,
    pub phone: &'a Value,
    pub segments: &'a [Segment],
    pub actions: &'a [Action],
    pub moment: &'a Moment,
}

/// Whether the model that listens wants the one that acts to look. `acted` is how far that one had
/// read when it was last asked.
pub(super) async fn wakes(
    app: &App,
    (config, runtime): (&JanitorConfig, ArbiterRuntime),
    view: &View<'_>,
    acted: Option<&(Option<u32>, String)>,
) -> Result<Heard, String> {
    let mut shown = shown(app, view).await?;
    shown["read_before"] = json!(
        acted.map(|(segment, unsettled)| json!({"segment": segment, "unsettled": unsettled}))
    );
    heard(&ask(app, (config, runtime), &shown, LISTENS, LISTENS_WITHIN).await?)
}

/// What the model that acts wants done.
pub(super) async fn read(
    app: &App,
    (config, runtime): (&JanitorConfig, ArbiterRuntime),
    view: &View<'_>,
) -> Result<Judgment, String> {
    let shown = shown(app, view).await?;
    verdict(&ask(app, (config, runtime), &shown, SCHEMA, WITHIN).await?)
}

async fn ask(
    app: &App,
    (config, runtime): (&JanitorConfig, ArbiterRuntime),
    shown: &Value,
    schema: &str,
    within: Duration,
) -> Result<String, String> {
    let reading = Reading {
        instructions: config.prompt.clone(),
        asked: format!("INPUT:\n{shown}"),
        schema: schema.to_owned(),
        model: runtime.model,
        effort: runtime.effort,
        read_dir: None,
    };
    crate::once::read_on(app, &runtime.backend, &reading, within)
        .await
        .map_err(|why| why.words())
}

/// What the instructions do not say of a conversation: they are written for one question.
const GOES_ON: &str = "This conversation lasts as long as the recording. The first message shows \
everything. Each later one shows only what is new or different since the message before it; what \
it leaves out is as it was. `stream` then holds only the segments that came or were written again, \
and a list given as `changed` and `gone` names only those entries. Answer each message with what \
they want done now that has not been done.";

/// How long an answer is waited for in a conversation. Then the question is asked by itself.
const GOES_ON_WITHIN: Duration = Duration::from_secs(20);

/// How much a conversation is told, in bytes, before another takes its place: well inside the
/// 200,000 tokens a model holds, at the two bytes and a quarter that JSON has to a token.
const FULL: usize = 330_000;

/// The model that acts, kept at hand for one recording: it has read everything once, and is told
/// what is new.
pub(super) struct Conversation {
    open: Open,
    prompt: String,
    runtime: ArbiterRuntime,
    /// What it was last shown, as it would be shown to a model that knows nothing.
    knows: Value,
    told: usize,
    pub used: Instant,
}

impl Conversation {
    /// Starts it and lets it read everything but the words. `None` where the tool of this
    /// janitor cannot go on reading.
    pub async fn begin(
        app: &App,
        (config, runtime): (&JanitorConfig, ArbiterRuntime),
        view: &View<'_>,
    ) -> Result<Option<Self>, String> {
        let reading = Reading {
            instructions: format!("{}\n\n{GOES_ON}", config.prompt),
            schema: SCHEMA.to_owned(),
            model: runtime.model.clone(),
            effort: runtime.effort.clone(),
            ..Reading::default()
        };
        let Some(open) = Open::start(app, &runtime.backend, &reading).map_err(|why| why.words())?
        else {
            return Ok(None);
        };
        let knows = shown(app, view).await?;
        let first = format!("INPUT:\n{knows}");
        let (_, open) = (open.ask(app, &first, WITHIN).await).map_err(|why| why.words())?;
        Ok(Some(Self {
            open,
            prompt: config.prompt.clone(),
            runtime,
            told: first.len(),
            knows,
            used: Instant::now(),
        }))
    }

    /// Whether it is still what the settings say, and has room.
    pub fn fits(&self, config: &JanitorConfig, runtime: &ArbiterRuntime) -> bool {
        self.prompt == config.prompt && self.runtime == *runtime && self.told < FULL
    }

    /// What the model wants done. The conversation is over where it gives no such answer.
    pub async fn read(mut self, app: &App, view: &View<'_>) -> Result<(Judgment, Self), String> {
        let now = shown(app, view).await?;
        let news = format!("INPUT:\n{}", since(&self.knows, &now));
        let (raw, open) =
            (self.open.ask(app, &news, GOES_ON_WITHIN).await).map_err(|why| why.words())?;
        self.open = open;
        self.told += news.len() + raw.len();
        self.knows = now;
        self.used = Instant::now();
        Ok((verdict(&raw)?, self))
    }
}

/// What is different in `now` from what a model was shown `before`: whole fields, but of the
/// long lists only the entries, and of the words only the segments. Nothing is judged or left
/// out here: the two together are always all of `now`.
fn since(before: &Value, now: &Value) -> Value {
    let mut news = json!({"unsettled": now["unsettled"]});
    for (field, value) in now.as_object().into_iter().flatten() {
        let old = &before[field];
        if value == old {
            continue;
        }
        let named_by = match field.as_str() {
            "can" => Some("do"),
            "agents" => Some("session"),
            "playable" | "dashboards" => Some("id"),
            _ => None,
        };
        let rows = |list: &Value| list.as_array().cloned().unwrap_or_default();
        let new = |rows: Vec<Value>, old: &[Value]| -> Vec<Value> {
            let known: BTreeSet<String> = old.iter().map(Value::to_string).collect();
            rows.into_iter()
                .filter(|row| !known.contains(&row.to_string()))
                .collect()
        };
        news[field] = match named_by {
            Some(name) => {
                let here: BTreeSet<String> = rows(value)
                    .iter()
                    .map(|row| row[name].to_string())
                    .collect();
                let gone: Vec<Value> = rows(old)
                    .into_iter()
                    .map(|mut row| row[name].take())
                    .filter(|name| !here.contains(&name.to_string()))
                    .collect();
                json!({"changed": new(rows(value), &rows(old)), "gone": gone})
            }
            None if field == "stream" => json!(new(rows(value), &rows(old))),
            None => value.clone(),
        };
    }
    news
}

/// Minutes and seconds into the recording.
fn at(ms: Option<u64>) -> Option<String> {
    ms.map(|ms| format!("{}:{:02}", ms / 60_000, ms / 1000 % 60))
}

async fn shown(app: &App, view: &View<'_>) -> Result<Value, String> {
    let View {
        live,
        phone,
        segments,
        actions,
        moment,
    } = *view;
    let now = app.clock.now_ms();
    let directory = app.fleet.directory();
    let open: Vec<_> = directory
        .members
        .iter()
        .filter(|member| {
            let record = &member.record;
            record.archived_at_ms.is_none()
                && !record.is_janitor
                && !record.is_oracle_internal
                && member.agent.view().status.moved.is_none()
        })
        .collect();
    let agents: Vec<Value> = open
        .iter()
        .map(|member| {
            let record = &member.record;
            let mut agent = json!({
                "session": record.session, "name": record.persona, "folder": record.cwd,
            });
            if record.is_helper() {
                agent["helper"] = json!(true);
            }
            if let Some(why) = act::closed(app, record, &live.device_id) {
                agent["cannot_be_messaged"] = json!(why);
            }
            agent
        })
        .collect();
    // What such an agent made, and what is typed to it, goes to no model but its own.
    let private: BTreeSet<&str> = directory
        .members
        .iter()
        .chain(directory.janitors.iter())
        .map(|member| &member.record)
        .filter(|record| record.bound() || !record.speaks_to_cloud())
        .map(|record| record.session.as_str())
        .collect();
    let playable: Vec<Value> = crate::library::search_readable(
        app,
        &Reader::Unknown,
        "",
        usize::MAX,
        |artifact| {
            matches!(artifact.kind.as_str(), "video" | "audio")
                && !private.contains(artifact.session.as_str())
        },
        playable,
    );
    let stream: Vec<Value> = segments
        .iter()
        .map(|segment| {
            json!({
                "segment": segment.seq, "at": at(segment.start_ms),
                "speaker": segment.speaker, "text": segment.text,
            })
        })
        .collect();
    let done: Vec<Value> = actions
        .iter()
        .map(|action| {
            json!({
                "do": action.what, "params": action.params, "because": action.because,
                "segment": action.segment, "status": action.status, "error": action.error,
                "result": action.receipt, "seconds_ago": (now - action.decided_at_ms).max(0) / 1000,
            })
        })
        .collect();
    let lockdown = app
        .lockdown
        .active_status_for_caller(now, Some(&live.device_id))
        .map(|lock| json!({"minutes_left": lock.remaining_seconds / 60}));
    let local = jiff::Timestamp::from_millisecond(now)
        .map(|at| at.to_zoned(jiff::tz::TimeZone::system()))
        .map(|at| at.strftime("%A %Y-%m-%d %H:%M").to_string())
        .ok();
    let dashboards = dashboards(app).await?;
    Ok(json!({
        "local_time": local,
        "stream": stream,
        "unsettled": moment.unsettled,
        "saved_seconds_ago": live.saved_at_ms.map(|at| (now - at).max(0) / 1000),
        "phone": {
            "now": moment.now,
            "screen": screen(&phone["ui"], &private),
            "settings": phone["settings"],
        },
        "done": done,
        "can": can(phone),
        "agents": agents,
        "tools": tools(app),
        "playable": playable,
        "dashboards": dashboards,
        "lockdown": lockdown,
    }))
}

/// What a new agent can run on here.
fn tools(app: &App) -> Vec<&'static str> {
    if crate::config::EffectiveGateway::for_app(app).profiles_only() {
        return vec![clarp_backend::gateway::ID];
    }
    let there = |tool: &&str| janitor_defaults::there(tool);
    crate::models::TOOLS.into_iter().filter(there).collect()
}

fn playable(artifact: &Artifact) -> Value {
    json!({
        "id": artifact.artifact_id, "type": artifact.kind, "title": artifact.title,
        "about": artifact.summary, "made_by": artifact.session,
    })
}

async fn dashboards(app: &App) -> Result<Vec<Value>, String> {
    if !app.features.has("dashboards") {
        return Ok(Vec::new());
    }
    let left_out = LeftOut::of(app, Reader::Unknown);
    let root = app.config.data_dir.join("dashboards");
    tokio::task::spawn_blocking(move || {
        clarp_dashboards::discover_all(&root)
            .iter()
            .filter(|found| left_out.reads_made_by(found.manifest.maker.as_deref()))
            .map(|found| {
                let told = clarp_dashboards::payload::summary(found);
                json!({"id": told["id"], "title": told["title"]})
            })
            .collect()
    })
    .await
    .map_err(|why| why.to_string())
}

/// The phone's screen as it reports it. Where the chat of a private agent is open, only that:
/// what stands in it, a draft too, is that agent's.
fn screen(ui: &Value, private: &BTreeSet<&str>) -> Value {
    fn names(value: &Value, private: &BTreeSet<&str>) -> bool {
        match value {
            Value::String(text) => private.contains(text.as_str()),
            Value::Array(items) => items.iter().any(|item| names(item, private)),
            Value::Object(fields) => fields.values().any(|item| names(item, private)),
            _ => false,
        }
    }
    if names(ui, private) {
        json!({"withheld": "a private agent's chat is on the screen"})
    } else {
        ui.clone()
    }
}

/// Everything that can be done now: what the Host does itself, then what the phone says it can.
fn can(phone: &Value) -> Vec<Value> {
    let own = |what: &str, about: &str, params: Value| json!({"do": what, "about": about, "params": params, "tap": false});
    let mut can = vec![
        own(
            act::MESSAGE,
            "Send a message to one of the agents. It is read when the agent is free.",
            json!({"session": "string", "text": "string"}),
        ),
        own(
            act::CREATE,
            "Make a new agent, which is also how a new chat is started. Leave out what they did not say: it then gets a free name, the usual folder and the usual tool. folder is one that exists, such as that of an agent on the same project; tool is one of tools; model is as that tool names it. task is its first message, and all that it knows. Without one it waits to be written to.",
            json!({"name": "string?", "folder": "string?", "tool": "string?", "model": "string?", "task": "string?"}),
        ),
        own(
            act::NOTE,
            "Write a note for the person to read later. Works during Lockdown too.",
            json!({"text": "string"}),
        ),
        own(
            act::NOTE_EDIT,
            "Replace the whole text of a note, such as one that was written before the thought was finished. Its id is the note_id in the result of the action that made it.",
            json!({"id": "string", "text": "string"}),
        ),
    ];
    let mut known: BTreeSet<&str> = act::OWN.into();
    // Only the Host message path checks privacy and can withdraw a queued turn.
    known.insert("agent.prompt");
    for command in phone["commands"].as_array().into_iter().flatten() {
        let Some(what) = command["id"].as_str() else {
            continue;
        };
        if !known.insert(what) {
            continue;
        }
        let mut row = json!({
            "do": what, "about": command["description"], "params": command["params_schema"],
            "tap": act::usually_asks(what, phone),
        });
        if command["available"] == false {
            row["not_now"] = command["disabled_reason"].clone();
        }
        can.push(row);
    }
    // An app from before the catalogue says only the names.
    for what in phone["supported_actions"].as_array().into_iter().flatten() {
        if let Some(what) = what.as_str().filter(|what| known.insert(what)) {
            can.push(json!({"do": what, "tap": act::usually_asks(what, phone)}));
        }
    }
    can
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "judge_tests.rs"]
mod tests;
