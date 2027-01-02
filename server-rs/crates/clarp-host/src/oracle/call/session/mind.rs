//! The agent that thinks behind the voice ([`clarp_kernel::oracle::mind`]): the user's words go
//! to its own conversation as a message of theirs, with what was heard of the talk, and what it
//! writes goes to the voice the moment it is written.

use std::sync::Arc;

use clarp_actor::conversation::{Versioned, Which};
use clarp_kernel::conversation::Entry;
use clarp_kernel::fluid::Fluid;
use clarp_kernel::oracle::mind;
use clarp_protocol::requests::SendRequest;

use super::beside::Beside;
use super::*;
use crate::edge::{OracleDestination, OracleSpeaker, paired_by_the_user, send_oracle_message};
use crate::voice_timeline;

/// How many rows of the agent's conversation are read at a time, and how many of its newest
/// messages the voice begins with.
const ROWS_AT_A_TIME: usize = 50;
const CHAT_ROWS: usize = 12;

const RESTS: &str = "The deeper mind has finished with what the user last said. It is not working \
    on anything now.";

pub(super) struct Mind {
    member: Arc<Member>,
    /// The phone the call is on, where it is one.
    device_id: Option<String>,
    /// The app it is in is the user's own.
    in_person: bool,
    /// Nothing the agent wrote before the call is said in it.
    began_ms: i64,
    /// Up to where its conversation was read; none before it was.
    read_to: Option<u64>,
    /// The replies that were taken up, by their id: each once, however often its row changes.
    taken: BTreeSet<String>,
    /// The user's words are on their way to it. What they say meanwhile goes after them.
    sending: bool,
    /// Since when it has words of the user's that it has not finished with.
    at_work_since: Option<i64>,
    /// What is new in its conversation, and up to where that read it, as a tick asked for it.
    reading: Beside<(Option<u64>, Vec<Versioned>)>,
    /// That it is at rest, to be said after what it wrote until then.
    rested: Option<String>,
}

impl Mind {
    pub(super) fn of(app: &App, call: &Call) -> Option<Self> {
        let member = behind(app, call)?;
        let phone = call.owner != clarp_kernel::calls::ADMINISTRATOR;
        Some(Self {
            member,
            device_id: phone.then(|| call.owner.clone()),
            in_person: !phone || paired_by_the_user(app, &call.owner),
            began_ms: app.clock.now_ms(),
            read_to: None,
            taken: BTreeSet::new(),
            sending: false,
            at_work_since: None,
            reading: Beside::default(),
            rested: None,
        })
    }

    /// What of its conversation is new since it was read. `None`: it is slow to answer, and a
    /// later tick has it.
    async fn news(&mut self) -> Option<Vec<Versioned>> {
        let (member, read_to, began_ms) = (&self.member, self.read_to, self.began_ms);
        let asks = || Self::read(member.clone(), read_to, began_ms);
        let (read_to, news) = self.reading.answer(asks).await?;
        self.read_to = read_to;
        Some(news)
    }

    /// The rows of the agent's conversation after `read_to`, or since `began_ms` where it was
    /// not read yet, and up to where it is read with them.
    async fn read(
        member: Arc<Member>,
        read_to: Option<u64>,
        began_ms: i64,
    ) -> (Option<u64>, Vec<Versioned>) {
        let agent = &member.agent;
        let mut read_to = match read_to {
            Some(read_to) => read_to,
            None => match agent.revision_at(began_ms).await {
                Ok(at) => at,
                Err(_) => return (None, Vec::new()),
            },
        };
        let mut news = Vec::new();
        while agent.view().status.head_revision > read_to {
            // One that cannot answer now is asked again a moment later.
            let Ok(page) = agent.after(read_to, ROWS_AT_A_TIME, Which::All).await else {
                break;
            };
            let moved = page.latest_revision > read_to;
            read_to = read_to.max(page.latest_revision);
            news.extend(page.entries);
            if !page.has_more || !moved {
                break;
            }
        }
        (Some(read_to), news)
    }

    /// The text of a row the voice is to be given: a finished reply of this call's time that
    /// was not taken up yet. What the agent writes to another agent is not for the user, what
    /// the user spoke over was stopped before it was finished, and a reply of no turn is another
    /// model's (the front desk of a casual chat).
    fn takes(&mut self, row: Versioned) -> Option<String> {
        let stopped = row
            .turn
            .is_some_and(|end| matches!(end.status.as_str(), "interrupted" | "replaced"));
        let Entry::Reply(reply) = row.entry else {
            return None;
        };
        let new = !row.live
            && !stopped
            && reply.turn != 0
            && row.coordination.is_none()
            && row.ts_ms >= self.began_ms
            && !python::strip(&reply.text).is_empty()
            && self.taken.insert(reply.id);
        new.then_some(reply.text)
    }

    /// The agent is at rest after the user's words: what the voice is told of it.
    fn rests(&mut self) -> Option<String> {
        let since = self.at_work_since.filter(|_| !self.sending)?;
        let view = self.member.agent.view();
        let status = &view.status;
        if status.live.is_some() || !status.waiting.is_empty() || status.queue_depth > 0 {
            return None;
        }
        let ended = view.ended.as_ref().filter(|end| end.ended_at_ms >= since)?;
        self.at_work_since = None;
        Some(match ended.status.as_str() {
            "completed" => RESTS.to_owned(),
            other => format!(
                "The deeper mind's work on what the user last said ended without finishing \
                 ({other}). Nothing more of it is coming by itself."
            ),
        })
    }
}

/// The agent of a call that has one behind its voice, while it is still the one the call was
/// opened with.
fn behind(app: &App, call: &Call) -> Option<Arc<Member>> {
    let id = call.asked.direct_agent_id.as_deref();
    let id = id.filter(|_| call.asked.strategy == Strategy::AgentMind)?;
    tools::pinned_contact(app, &call.asked.contact, id)
        .filter(|member| tools::permits_transcript(member))
}

/// What the voice of such a call is told when it begins.
pub(super) async fn voice_of(app: &App, call: &Call) -> Option<String> {
    let member = behind(app, call)?;
    let chat = tools::newest_said(&member, CHAT_ROWS).await;
    Some(mind::voice(&member.record.persona, &chat))
}

impl Session<'_> {
    /// Once the user has finished, the agent is given what they said, over what it is doing.
    pub(super) fn mind_hears(&mut self) {
        let now = self.now();
        let Some(mind) = self.mind.as_mut().filter(|mind| !mind.sending) else {
            return;
        };
        let Some(turn) = self.machine.mind_turn(now) else {
            return;
        };
        mind.sending = true;
        mind.at_work_since = Some(now.wall_ms);
        mind.rested = None;
        let trace = ids::hex(8);
        let session = mind.member.record.session.clone();
        voice_timeline::record(
            self.app,
            "mind_asked",
            json!({ "session": session, "trace_id": trace, "text": turn.words,
                "detail": { "thread_id": self.call.thread_id, "talk": turn.talk } }),
        );
        let request = SendRequest {
            session,
            text: turn.words,
            trace_id: Some(trace),
            ..SendRequest::default()
        };
        let fluid = Fluid {
            mind: Some(turn.talk),
            ..Fluid::default()
        };
        let (app, came) = (self.app.clone(), self.came.clone());
        let (agent_id, device_id) = (mind.member.record.agent_id.clone(), mind.device_id.clone());
        let (in_person, by_a_tool) = (mind.in_person, self.call.by_a_tool.is_so());
        tokio::spawn(async move {
            let to = OracleDestination::Mind(&agent_id, &fluid);
            let speaker = OracleSpeaker {
                device_id: device_id.as_deref(),
                in_person,
                by_a_tool,
            };
            let sent = send_oracle_message(&app, request, to, speaker).await;
            let taken = sent.map(|_| ()).map_err(|why| why.message().to_string());
            let _ = came.send(Came::Asked(taken));
        });
    }

    pub(super) fn mind_asked(&mut self, taken: Result<(), String>) {
        let Some(mind) = &mut self.mind else {
            return;
        };
        mind.sending = false;
        if let Err(why) = taken {
            mind.at_work_since = None;
            eprintln!("clarp-host: the agent of a live call did not get the user's words: {why}");
            let fact = format!(
                "The deeper mind did not get what the user just said, and is not working on it: \
                 {why}"
            );
            self.machine.mind_state(&fact, &mut self.said);
        }
    }

    /// What the agent wrote since goes to the voice, each text whole; then, once it is at rest,
    /// that it is.
    pub(super) async fn mind_speaks(&mut self) {
        let Some(mind) = &mut self.mind else {
            return;
        };
        // Taken before the rows are asked for: what it wrote last is among them.
        if mind.reading.is_idle() && mind.rested.is_none() {
            mind.rested = mind.rests();
        }
        let Some(news) = mind.news().await else {
            return;
        };
        for row in news {
            let Some(text) = mind.takes(row) else {
                continue;
            };
            let given = self.machine.mind_wrote(&text, &mut self.said);
            voice_timeline::record(
                self.app,
                "mind_wrote",
                json!({ "session": mind.member.record.session, "text": text,
                    "detail": { "thread_id": self.call.thread_id, "given": given } }),
            );
        }
        if let Some(fact) = mind.rested.take() {
            self.machine.mind_state(&fact, &mut self.said);
        }
    }
}
