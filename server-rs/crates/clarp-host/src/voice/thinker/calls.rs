//! The calls that a model thinks along in, each with one agent. They are kept in memory alone: a
//! Host that starts again has none, and the call goes on without.
//!
//! What the user says until it is sent is one utterance, and has a name (`nonce`) that this Host
//! gives it. Once it is sent it is over, and the next has another. A send that comes again under
//! the same id is given what the first was given.
use super::{Thinker, Utterance, lock};
use crate::edge::App;
use crate::fleet::{AgentRecord, Member};
use crate::live_agent::inspector::Segment;
use clarp_kernel::call_thinking::Mode;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// How long a call may be silent here before nobody is taken to be in it. An app that speaks
/// again opens another.
const IDLE: Duration = Duration::from_secs(10 * 60);
/// How often it is looked whether the call is still up and the agent the same.
const LOOKS: Duration = Duration::from_secs(60);
/// How many utterances of a call can still be looked into, the newest.
const KEPT: usize = 20;

pub(super) const CHANGED: &str = "call_thinking.changed";
const IS_OVER: &str = "the call is over";
const FELL_SILENT: &str = "nothing was heard from the app for ten minutes";
const REPLACED: &str = "the app began anew";

#[derive(Default)]
pub(crate) struct Calls(Mutex<HashMap<String, Arc<Call>>>);

/// Whose call it is, as [`crate::calls::caller`] names them, and which.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Whose {
    pub owner: String,
    pub call_id: Option<String>,
}

impl Whose {
    pub fn scope(&self) -> super::settings::Scope {
        if self.call_id.is_some() {
            super::settings::Scope::Call
        } else {
            super::settings::Scope::VoiceMessage
        }
    }
}

pub(super) struct Call {
    pub id: String,
    pub whose: Whose,
    pub agent_id: String,
    pub session: String,
    pub mode: Mode,
    pub thinker: Arc<Thinker>,
    spoken: Mutex<Spoken>,
    /// Why nobody thinks along any more, once that is so.
    over: watch::Sender<Option<String>>,
}

struct Spoken {
    touched: Instant,
    /// The oldest first. There is always one, and only the last can still be heard.
    said: Vec<Said>,
}

struct Said {
    nonce: String,
    utterance: Arc<Utterance>,
    /// The message they were sent as.
    sent_as: Option<String>,
}

/// What became of words that were heard.
#[derive(Debug, PartialEq)]
pub(super) enum Heard {
    Taken,
    /// As new or newer ones came before.
    Late,
    /// They were sent, or given up. The next go under this name.
    Over(String),
    /// There are no words of this name.
    Unknown,
}

fn said(thinker: &Thinker) -> Said {
    Said {
        nonce: crate::ids::hex(16),
        utterance: thinker.utterance(),
        sent_as: None,
    }
}

/// A preview can end inside a word. Extending that word can change a
/// number or a name, so only reuse a complete prefix.
pub(super) fn continues(before: &str, now: &str) -> bool {
    before.is_empty()
        || now.strip_prefix(before).is_some_and(|more| {
            more.is_empty()
                || more.starts_with(char::is_whitespace)
                || more.chars().all(|c| c.is_ascii_punctuation())
        })
}

impl Call {
    pub fn new(whose: Whose, record: &AgentRecord, mode: Mode, thinker: Arc<Thinker>) -> Arc<Self> {
        let spoken = Spoken {
            touched: Instant::now(),
            said: vec![said(&thinker)],
        };
        Arc::new(Self {
            id: crate::ids::hex(16),
            whose,
            agent_id: record.agent_id.clone(),
            session: record.session.clone(),
            mode,
            thinker,
            spoken: Mutex::new(spoken),
            over: watch::Sender::new(None),
        })
    }

    /// The name of the words that can be heard now.
    pub fn nonce(&self) -> String {
        let spoken = lock(&self.spoken);
        let last = spoken.said.last();
        last.map(|said| said.nonce.clone()).unwrap_or_default()
    }

    /// Whether words had this name.
    pub fn knows(&self, nonce: &str) -> bool {
        let spoken = lock(&self.spoken);
        spoken.said.iter().any(|said| said.nonce == nonce)
    }

    /// Gives up the words so far: the next begin.
    fn anew(&self) {
        let mut spoken = lock(&self.spoken);
        spoken.touched = Instant::now();
        self.next(&mut spoken);
    }

    fn next(&self, spoken: &mut Spoken) {
        spoken.said.push(said(&self.thinker));
        let older = spoken.said.len().saturating_sub(KEPT);
        spoken.said.drain(..older);
    }

    /// Takes in the words so far. See [`Thinker::hear`].
    pub fn hear(
        &self,
        app: &App,
        nonce: &str,
        (revision, unsettled): (u64, &str),
        segments: Vec<Segment>,
    ) -> Heard {
        let mut spoken = lock(&self.spoken);
        spoken.touched = Instant::now();
        let Some((last, earlier)) = spoken.said.split_last_mut() else {
            return Heard::Unknown;
        };
        if last.nonce == nonce && self.whose.call_id.is_none() {
            // Dictation sends the entire preview. A replacement gets fresh receipts.
            // An answer already in flight can only reach the retired utterance.
            let replaced = {
                let heard = lock(&last.utterance.heard);
                revision > heard.stream.revision
                    && !continues(heard.stream.unsettled.trim(), unsettled.trim())
            };
            if replaced {
                last.utterance = self.thinker.utterance();
                last.utterance
                    .fresh_reader
                    .store(true, std::sync::atomic::Ordering::Release);
            }
        }
        if last.nonce != nonce {
            return match earlier.iter().any(|said| said.nonce == nonce) {
                true => Heard::Over(last.nonce.clone()),
                false => Heard::Unknown,
            };
        }
        let heard = &last.utterance;
        match self.thinker.hear(app, heard, revision, unsettled, segments) {
            true => Heard::Taken,
            false => Heard::Late,
        }
    }

    /// The words are sent as this message: what was found for them by now, which is the same
    /// whenever the message comes again. It never waits. Nothing for words that went with
    /// another message, or that were given up.
    pub fn sent(&self, nonce: &str, message: &str) -> Option<Value> {
        let mut spoken = lock(&self.spoken);
        spoken.touched = Instant::now();
        let at = spoken.said.iter().position(|said| said.nonce == nonce)?;
        let newest = at + 1 == spoken.said.len();
        let said = &mut spoken.said[at];
        if said.sent_as.is_none() && newest {
            said.sent_as = Some(message.to_owned());
            let found = said.utterance.claim();
            self.next(&mut spoken);
            return found;
        }
        let same = said.sent_as.as_deref() == Some(message);
        same.then(|| said.utterance.claim()).flatten()
    }

    /// The utterances for the user to look into, the oldest first.
    pub fn utterances(&self) -> Vec<Value> {
        let mut spoken = lock(&self.spoken);
        spoken.touched = Instant::now();
        let said: Vec<_> = (spoken.said.iter())
            .map(|said| (said.utterance.clone(), said.sent_as.clone()))
            .collect();
        drop(spoken);
        let told = said.into_iter().map(|(utterance, sent_as)| {
            let mut told = utterance.inspect();
            told["sent_as"] = json!(sent_as);
            told
        });
        told.collect()
    }

    /// What goes on, without a word of what was said or found: every client of this Host is told.
    pub fn status(&self) -> Value {
        let last = lock(&self.spoken)
            .said
            .last()
            .map(|it| it.utterance.clone());
        let mut status = last.map_or_else(|| json!({}), |last| last.status());
        if let Some(why) = &*self.over.borrow() {
            status["status"] = json!("ended");
            status["looking_up"] = json!([]);
            status["reason"] = json!(why);
        }
        status["session_id"] = json!(self.id);
        status["call_id"] = json!(self.whose.call_id);
        status["session"] = json!(self.session);
        status["agent_id"] = json!(self.agent_id);
        status["mode"] = json!(self.mode);
        status
    }

    fn end(&self, why: &str) {
        self.over.send_if_modified(|over| {
            let first = over.is_none();
            over.get_or_insert_with(|| why.to_owned());
            first
        });
        self.thinker.end();
    }

    /// How long until it has been silent for `idle`.
    fn left(&self, idle: Duration) -> Duration {
        idle.saturating_sub(lock(&self.spoken).touched.elapsed())
    }
}

impl Calls {
    /// Has a model think along in this call, or says why none does. Asked again for a call it
    /// thinks along in already, it is the same one, and the words so far are given up.
    pub(super) async fn open(
        &self,
        app: &App,
        member: &Member,
        whose: Whose,
        mode: Mode,
    ) -> Result<Arc<Call>, String> {
        let record = &member.record;
        let there = lock(&self.0)
            .values()
            .find(|call| {
                whose.call_id.is_some()
                    && call.whose == whose
                    && call.agent_id == record.agent_id
                    && call.mode == mode
            })
            .cloned();
        if let Some(call) = there
            && call.thinker.fits(app).is_ok()
        {
            call.anew();
            return Ok(call);
        }
        let thinker = Thinker::open(app, record, whose.scope()).await?;
        let call = Call::new(whose, record, mode, thinker);
        self.begin(app, call.clone(), IDLE);
        Ok(call)
    }

    /// Takes the place of the calls that the same app was in with the same agent.
    pub(super) fn begin(&self, app: &App, call: Arc<Call>, idle: Duration) {
        self.end_where(REPLACED, |other| {
            other.whose.call_id.is_some()
                && call.whose.call_id.is_some()
                && other.whose.owner == call.whose.owner
                && other.agent_id == call.agent_id
        });
        lock(&self.0).insert(call.id.clone(), call.clone());
        // A one-shot dictation starts on the first preview. In particular a
        // cancelled capture with no words never opens a model conversation.
        if call.whose.call_id.is_some() {
            let (host, thinker) = (app.clone(), call.thinker.clone());
            tokio::spawn(async move {
                // It is asked again with the first words.
                if let Err(why) = thinker.begin(&host).await {
                    eprintln!("clarp-host: a model that thinks along was not ready: {why}");
                }
            });
        }
        tokio::spawn(watch_over(app.clone(), call, idle));
    }

    pub(super) fn get(&self, id: &str) -> Option<Arc<Call>> {
        lock(&self.0).get(id).cloned()
    }

    /// Ends those that are meant, and lets go of all they held.
    pub(super) fn end_where(&self, why: &str, is_meant: impl Fn(&Call) -> bool) {
        let meant: Vec<_> = lock(&self.0).extract_if(|_, call| is_meant(call)).collect();
        for (_, call) in meant {
            call.end(why);
        }
    }

    pub(super) fn end(&self, id: &str, why: &str) {
        self.end_where(why, |call| call.id == id);
    }
}

/// Tells the apps of what changes, and ends it when nobody can be in the call any more.
async fn watch_over(app: App, call: Arc<Call>, idle: Duration) {
    let (mut changes, mut over) = (call.thinker.changes(), call.over.subscribe());
    let mut told = Value::Null;
    loop {
        let status = call.status();
        if status != told {
            told.clone_from(&status);
            let mut event = status;
            event["type"] = json!(CHANGED);
            app.hub.ephemeral(event, app.clock.now_ms());
        }
        if over.borrow_and_update().is_some() {
            return;
        }
        let looks = call.left(idle).min(LOOKS);
        tokio::select! {
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
                continue;
            }
            _ = over.changed() => continue,
            () = tokio::time::sleep(looks) => {}
        }
        if call.left(idle).is_zero() {
            app.mouth.thinkers.end(&call.id, FELL_SILENT);
        } else if let Some(id) = &call.whose.call_id
            && !app.calls.is_up(&app, id).await
        {
            app.mouth.thinkers.end(&call.id, IS_OVER);
        } else if let Err(why) = call.thinker.fits(&app) {
            app.mouth.thinkers.end(&call.id, &why);
        }
    }
}
