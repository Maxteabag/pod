//! The herald: an agent that has something to say raises its hand.
//!
//! When an agent says something aloud and its user is not with that agent, the reply is
//! not played over whatever the user is doing. A short clip is played instead, "<name>
//! here, ready for an update.", and the reply is held until the user turns to that agent:
//! opens it, writes to it, or says that it may speak ([`Herald::answered`]). A reply of a few words is played at
//! once. The user is with an agent when it is the open/focused one, or for a minute after a
//! message went to it. A focused agent never raises a herald, even while awaiting another.
//!
//! This is the Python Host's rule (`server/lib/herald.py`), and it is on there unless the
//! owner turns it off. What the user's words mean to who waits is not read here: a model does
//! (`clarp-host`, `voice/herald_answer.rs`). Here it is a machine without clocks, voices
//! or streams of its own: it is told what happens and says what is to be played. Making
//! the herald's clip takes an engine and a while, so a clip that raises a hand is taken in
//! two steps ([`Herald::ingest`], [`Herald::made`]), and what happens in between is taken
//! as it comes.
//!
//! Held to the Python Host's own manager by
//! `tests/fixtures/herald-vectors.json`.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::python;

/// How long after a message the agent it went to is the only one heard at once.
pub const AWAITING_MS: i64 = 60_000;
/// How many signs a reply may have to be said at once, unless the owner says otherwise.
pub const SHORT_USUAL: i64 = 120;
/// The most the owner can set that to.
pub const SHORT_MOST: i64 = 2_000;
/// The settings' keys, as the Python Host keeps them.
pub const DISABLED_KEY: &str = "herald.disabled";
pub const SHORT_KEY: &str = "herald.speak_if_short_chars";
pub const BYPASS_KEY: &str = "herald.short_reply_bypass_enabled";

/// What the herald hands the voice resolver. A missing voice keeps persona fallback available.
pub fn voice_input(stored: &str) -> &str {
    let stored = crate::python::strip(stored);
    if crate::said::has_voice(Some(stored)) {
        stored
    } else {
        ""
    }
}

/// What the herald says for an agent: its name, or its session when it has none.
pub fn words(persona: &str, session: &str) -> String {
    let who = if persona.is_empty() { session } else { persona };
    format!("{} here, ready for an update.", python::strip(who))
}

/// How the owner has set the herald.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// Off: every agent is heard at once.
    pub disabled: bool,
    /// A reply of this many signs or fewer is said at once.
    pub short: i64,
    /// Whether short replies are said at once at all.
    pub bypass: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            disabled: false,
            short: SHORT_USUAL,
            bypass: true,
        }
    }
}

/// A truth value as the Python Host reads one it kept.
fn truth(kept: Option<&str>, otherwise: bool) -> bool {
    match kept {
        Some(kept) => {
            let kept = python::strip(kept).to_lowercase();
            matches!(kept.as_str(), "1" | "true" | "yes" | "on")
        }
        None => otherwise,
    }
}

impl Settings {
    /// From what is kept under the three keys.
    pub fn stored(disabled: Option<&str>, short: Option<&str>, bypass: Option<&str>) -> Self {
        let short = short
            .and_then(|kept| python::strip(kept).parse::<i64>().ok())
            .unwrap_or(SHORT_USUAL);
        Self {
            disabled: truth(disabled, false),
            short: short.clamp(0, SHORT_MOST),
            bypass: truth(bypass, true),
        }
    }

    /// As it is kept: each key with its text.
    pub fn kept(&self) -> Vec<(String, String)> {
        vec![
            (DISABLED_KEY.to_string(), self.disabled.to_string()),
            (SHORT_KEY.to_string(), self.short.to_string()),
            (BYPASS_KEY.to_string(), self.bypass.to_string()),
        ]
    }

    /// As an app reads it.
    pub fn told(&self) -> Value {
        json!({
            "disabled": self.disabled,
            "speak_if_short_chars": self.short,
            "short_reply_bypass_enabled": self.bypass,
        })
    }

    /// What `GET /herald/settings` answers.
    pub fn screen(&self) -> Value {
        json!({
            "settings": self.told(),
            "defaults": { "speak_if_short_chars": SHORT_USUAL, "short_reply_bypass_enabled": true },
            "limits": { "speak_if_short_chars": [0, SHORT_MOST] },
        })
    }

    /// The settings after an app changed some of them. The error is what the app is told.
    pub fn changed(&self, asked: &Value) -> Result<Self, String> {
        let Some(asked) = asked.as_object() else {
            return Err("herald settings must be an object".to_string());
        };
        let mut after = *self;
        if let Some(given) = asked.get("disabled") {
            after.disabled = given
                .as_bool()
                .ok_or("disabled must be a boolean".to_string())?;
        }
        if let Some(given) = asked.get("speak_if_short_chars") {
            let whole = match given {
                Value::Number(number) if !number.is_f64() => number.as_i64(),
                _ => None,
            };
            let Some(whole) = whole else {
                // A whole number too large to hold is one, and is out of range.
                return Err(match given {
                    Value::Number(number) if !number.is_f64() => {
                        format!("speak_if_short_chars must be between 0 and {SHORT_MOST}")
                    }
                    _ => "speak_if_short_chars must be an integer".to_string(),
                });
            };
            if !(0..=SHORT_MOST).contains(&whole) {
                return Err(format!(
                    "speak_if_short_chars must be between 0 and {SHORT_MOST}"
                ));
            }
            after.short = whole;
        }
        if let Some(given) = asked.get("short_reply_bypass_enabled") {
            after.bypass = given
                .as_bool()
                .ok_or("short_reply_bypass_enabled must be a boolean".to_string())?;
        }
        Ok(after)
    }
}

/// Something to be played, told to the apps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Play<C> {
    /// A clip of what an agent said. `across`: it is played whichever agent is open, and
    /// before what waits there (what was held, when its turn has come).
    Clip {
        session: String,
        clip: C,
        across: bool,
    },
    /// The clip that says the agent of this session has something.
    Herald { session: String },
}

/// A hand that is being raised: the herald's clip for it is being made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    pub session: String,
    token: u64,
}

/// What came of a clip that arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken<C> {
    /// It is played, with what was held before it; or it is held, and nothing is played.
    Decided(Vec<Play<C>>),
    /// It is held and its agent raises its hand: the herald's clip is to be made, and
    /// [`Herald::made`] told how that went.
    Raise(Attempt),
}

/// An agent whose hand is up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply<C> {
    pub session: String,
    /// What it holds, in the order it came.
    pub held: Vec<C>,
    /// When its hand went up.
    pub since_ms: i64,
    /// When the user last said "not now" to it.
    pub put_off_ms: Option<i64>,
}

/// Where the user is when a clip arrives.
#[derive(Debug, Clone, Copy)]
pub struct Moment<'a> {
    /// The session of the agent that is open; empty when none is.
    pub open: &'a str,
    pub now_ms: i64,
}

/// The herald's state: what is held, and for whom.
#[derive(Debug, Clone)]
pub struct Herald<C> {
    /// The agent a message just went to, and when.
    awaiting: Option<(String, i64)>,
    /// What is held, for each session, in the order it came.
    held: BTreeMap<String, Vec<C>>,
    /// The sessions whose hand is up, in the order their heralds played.
    pending: Vec<String>,
    /// When each of them raised it, and when the user last put it off.
    raised: BTreeMap<String, i64>,
    put_off: BTreeMap<String, i64>,
    /// The sessions whose herald is being made, each with the attempt's number.
    inflight: BTreeMap<String, u64>,
    attempts: u64,
}

impl<C> Default for Herald<C> {
    fn default() -> Self {
        Self {
            awaiting: None,
            held: BTreeMap::new(),
            pending: Vec::new(),
            raised: BTreeMap::new(),
            put_off: BTreeMap::new(),
            inflight: BTreeMap::new(),
            attempts: 0,
        }
    }
}

impl<C: Clone> Herald<C> {
    /// The sessions whose hand is up.
    pub fn pending(&self) -> Vec<&str> {
        self.pending.iter().map(String::as_str).collect()
    }

    /// What is held for a session.
    pub fn held(&self, session: &str) -> &[C] {
        self.held.get(session).map_or(&[], Vec::as_slice)
    }

    /// The hand of a session comes down.
    fn lower(&mut self, session: &str) {
        self.pending.retain(|pending| pending != session);
        self.raised.remove(session);
        self.put_off.remove(session);
    }

    /// Everything that is held of one session is played, across agents or as it comes.
    fn flush(&mut self, session: &str, across: bool) -> Vec<Play<C>> {
        self.lower(session);
        let held = self.held.remove(session).unwrap_or_default();
        held.into_iter()
            .map(|clip| Play::Clip {
                session: session.to_string(),
                clip,
                across,
            })
            .collect()
    }

    /// Nothing came of a clip that is held (no engine said it): it is not played later.
    /// A hand that is up for nothing else comes down.
    pub fn withdraw(&mut self, session: &str, is_it: impl Fn(&C) -> bool) {
        let Some(held) = self.held.get_mut(session) else {
            return;
        };
        held.retain(|clip| !is_it(clip));
        if held.is_empty() {
            self.held.remove(session);
            self.lower(session);
        }
    }

    /// The user opened an agent. The wait for another agent's answer is over (the user
    /// has moved on), and what this agent held is played.
    pub fn opened(&mut self, session: &str) -> Vec<Play<C>> {
        if session.is_empty() {
            return Vec::new();
        }
        if self
            .awaiting
            .as_ref()
            .is_some_and(|(awaited, _)| awaited != session)
        {
            self.awaiting = None;
        }
        self.flush(session, true)
    }

    /// A message went to an agent: for a minute its answer is the one that is waited for,
    /// and what it held is played. No session: nobody is waited for.
    pub fn sent(&mut self, session: &str, now_ms: i64) -> Vec<Play<C>> {
        if session.is_empty() {
            self.awaiting = None;
            return Vec::new();
        }
        self.awaiting = Some((session.to_string(), now_ms));
        self.flush(session, true)
    }

    /// Whether the user is with this session's agent now.
    ///
    /// The user is always with the currently focused/open agent (so it never raises a
    /// herald like "<name> here, ready for an update." while the user is already in its
    /// chat), as well as any agent a message was sent to within [`AWAITING_MS`].
    fn with(&self, session: &str, at: Moment) -> bool {
        if !at.open.is_empty() && session == at.open {
            return true;
        }
        match &self.awaiting {
            Some((awaited, since)) if at.now_ms - since < AWAITING_MS => awaited == session,
            _ => false,
        }
    }

    /// A clip that is played as it comes; behind what is held of its session, when
    /// something is and it is not that session's turn.
    fn direct(&mut self, session: &str, clip: C, its_turn: bool) -> Vec<Play<C>> {
        let mut plays = Vec::new();
        if self.held.contains_key(session) {
            if !its_turn {
                self.held.entry(session.to_string()).or_default().push(clip);
                return plays;
            }
            let across = self.pending.iter().any(|pending| pending == session);
            plays = self.flush(session, across);
        }
        plays.push(Play::Clip {
            session: session.to_string(),
            clip,
            across: false,
        });
        plays
    }

    /// A clip of what an agent said arrived. `signs` is how long what it says is, when
    /// that is known; `known` whether the Host has an agent of this session.
    pub fn ingest(
        &mut self,
        (session, clip): (&str, C),
        (signs, known): (Option<i64>, bool),
        at: Moment,
        settings: Settings,
    ) -> Taken<C> {
        if session.is_empty() {
            return Taken::Decided(self.direct(session, clip, false));
        }
        if self.with(session, at) {
            return Taken::Decided(self.direct(session, clip, true));
        }
        let short = settings.bypass && signs.is_some_and(|signs| signs <= settings.short);
        if settings.disabled || short || !known {
            return Taken::Decided(self.direct(session, clip, false));
        }
        // Held before the herald's clip is made, so that a user who turns to the agent
        // meanwhile finds it.
        self.held.entry(session.to_string()).or_default().push(clip);
        if self.pending.iter().any(|pending| pending == session)
            || self.inflight.contains_key(session)
        {
            return Taken::Decided(Vec::new());
        }
        self.attempts += 1;
        self.inflight.insert(session.to_string(), self.attempts);
        Taken::Raise(Attempt {
            session: session.to_string(),
            token: self.attempts,
        })
    }

    /// The herald's clip for a raised hand was made (`true`), or could not be. When the
    /// user has turned to the agent meanwhile, the herald is not played and what is held
    /// is; when the clip could not be made, the reply is played as if there were no
    /// herald.
    pub fn made(&mut self, attempt: &Attempt, clip_made: bool, at: Moment) -> Vec<Play<C>> {
        let session = attempt.session.as_str();
        if self.inflight.get(session) != Some(&attempt.token) {
            return Vec::new();
        }
        self.inflight.remove(session);
        if self.with(session, at) || !self.held.contains_key(session) {
            return self.flush(session, true);
        }
        if !clip_made {
            return self.flush(session, false);
        }
        self.pending.push(session.to_string());
        self.raised.insert(session.to_string(), at.now_ms);
        vec![Play::Herald {
            session: session.to_string(),
        }]
    }

    /// Who waits with a hand up, in the order they raised it, and what each holds.
    pub fn waiting(&self) -> Vec<Reply<C>> {
        let each = self.pending.iter().map(|session| Reply {
            session: session.clone(),
            held: self.held(session).to_vec(),
            since_ms: self.raised.get(session).copied().unwrap_or_default(),
            put_off_ms: self.put_off.get(session).copied(),
        });
        each.collect()
    }

    /// The user answered those whose hands are up: what the ones in `play` hold is played, in
    /// that order, and the ones in `dismiss` hold on to it with their hands still up, so that the
    /// user can let them speak later. Who has no hand up is passed over: they were heard, or
    /// opened, while the user's words were read.
    pub fn answered(&mut self, play: &[String], dismiss: &[String], now_ms: i64) -> Vec<Play<C>> {
        for session in dismiss {
            if self.pending.contains(session) {
                self.put_off.insert(session.clone(), now_ms);
            }
        }
        let mut plays = Vec::new();
        for session in play {
            if self.pending.contains(session) {
                plays.extend(self.flush(session, true));
            }
        }
        plays
    }
}
