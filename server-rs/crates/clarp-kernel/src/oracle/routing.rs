//! What the user asked is turned into work: the routing of a call of the Oracle.
//!
//! The voice says that it wants something done, and no more: it holds no tools. The Host
//! then waits until the user has stopped talking, shows a router the talk, the agents there
//! are and the work of the call, and does what the router answers with the tools of the
//! fleet, one action after the other: work is handed to an agent, an agent is stopped, an
//! answer that is kept is read again. Where the user goes on talking while the router
//! thinks, it is asked again; where they speak while an action is done, what follows is left
//! and their new words wait for the next routing. An action that was begun for some words is
//! written down before it is done, and never begun for the same words again. In a call in
//! which everything goes to the Oracle's contact no router is asked. A non-blocking
//! acknowledgement can precede the last words of a still open request.
//!
//! A routing is a [`Route`] the Host carries through its steps: it feeds what happened
//! ([`Fed`]) and is told what to do next ([`Step`]). The machine asks nobody anything itself.
//!
//! The Python Host's `oracle_live_stable.Conversation.route` and `oracle_strategy`, held to
//! them by `tests/fixtures/oracle-conversation-vectors.json`.

use std::cmp::Reverse;
use std::collections::{BTreeSet, VecDeque};

use serde_json::{Value, json};

use super::conversation::{
    Admission, Conversation, DirectAudio, Fragment, Now, ROUTE_FAILED, ROUTE_QUIET_MS, Strategy,
    VoiceProtocol, Wire, digest, operator,
};
use super::delegations::Delegation;
use super::voice;
use crate::python;

/// How often the router is asked for one wanting, while the user goes on talking.
const TRIES: u8 = 3;
/// How many tasks the router is shown, and how much of what each asked and answered.
const TASKS_SHOWN: usize = 20;
const REQUEST_SHOWN: usize = 2000;
const RESULT_SHOWN: usize = 6000;
/// How many signs of the user's words the contact is handed as they are, and how many of a
/// request are said back with its receipt.
const WORDS_HANDED: usize = 14_000;
const EXCERPT_SHOWN: usize = 600;
/// How much a router may answer.
const ANSWER_TOKENS: u32 = 2400;

const OWN_WORDS: &str = "Current user message, verbatim:\n";
const REFERENCE: &str = "\n\n<oracle-reference-data>";
const TO_THE_CONTACT: &str = "Handle the current user request using your normal Clarp tools \
    and coordinate agents when needed. Preserve independent ongoing work. Earlier dialogue is \
    context, not permission to repeat old actions. Stopping speech does not cancel worker \
    tasks. ";
const TOO_MANY_WORDS: &str =
    "Read the complete latest user message in the attached original-user reference.";
const NOTHING_TO_HAND: &str = "What would you like the primary contact to do?";
const UNCLEAR_REQUEST: &str = "The request may be incomplete. Ask the user to repeat the full \
    request. Do not repeat work already handed off.";
const RECEIPT_ONLY: &str = "Work admission only; this request has no verified result in this \
    receipt. Do not describe its requested work as completed.";
const NOT_ALOUD: &str =
    " The user asked for no handoff narration: do not mention this admission aloud.";

/// The router, a tool or the Host could not do its part.
struct Failed;

/// An action that waits for its file to be written, or for its tool to answer.
#[derive(Debug, Clone)]
struct Doing {
    name: String,
    arguments: Value,
    call_id: String,
    admitted: (i64, usize),
}

/// File confirmation and tool receipt are distinct. Only the latter may
/// finish work after a hold, and neither callback may be consumed twice.
#[derive(Debug, Clone)]
enum Awaiting {
    Begin,
    Quiet,
    Answer,
    Written(Doing),
    Receipt(Doing),
    Over,
}

/// One routing of what the voice wanted done.
#[derive(Debug, Clone)]
pub struct Route {
    connection: String,
    ident: String,
    tries: u8,
    /// The number the talk had when the router was asked, and the talk as it was shown.
    revision: i64,
    talk: Vec<Fragment>,
    /// The place of the next action among those of this answer, and the actions it had.
    index: usize,
    covered: BTreeSet<(String, String)>,
    items: VecDeque<Value>,
    awaiting: Awaiting,
}

/// What happened since the last step of a routing.
#[derive(Debug, Clone, Copy)]
pub enum Fed<'a> {
    /// The voice's wanting is taken up.
    Begin,
    /// The user has been quiet long enough ([`Conversation::quiet_at`]). `roster`: the agents
    /// there are, as the tools of the fleet list them; `contact_there`: the Oracle's contact
    /// is one of them.
    Quiet {
        roster: &'a Value,
        contact_there: bool,
    },
    /// What the router answered.
    Answer(&'a Value),
    /// Where the file of where a request came from was written.
    Written(&'a str),
    /// What the tool answered.
    Receipt(&'a Value),
    /// The router, a tool or the Host could not do its part.
    Failed,
}

/// What a routing needs next.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// The user is to have been quiet for a while: then [`Fed::Quiet`].
    Wait,
    /// The router is to be asked this ([`request`]): then [`Fed::Answer`].
    Ask(Value),
    /// This is to be written where the agent can read it: then [`Fed::Written`].
    Write(Value),
    /// A tool of the fleet is to do this: then [`Fed::Receipt`]. `admitted`: the number of
    /// the talk and the place the action was written down as begun under
    /// ([`Conversation::begun`]); its receipt is to be written with it.
    Do {
        name: String,
        arguments: Value,
        call_id: String,
        admitted: (i64, usize),
    },
    /// The routing is over.
    Over,
}

/// Additional router instructions appended when the Host provides an anonymous built-in
/// internal primary assistant and enriched active-agent roster for auto-routing.
pub const INTERNAL_PRIMARY_ROUTER_GUIDANCE: &str = "\nAuto-routing with built-in internal primary:\n\
- If the user names an agent, call delegate_to_agent for that agent.\n\
- If the user does NOT name an agent and one recent agent in the active roster clearly owns that exact repo, topic, or ongoing task (check cwd, personality, focus, recency, and recent_messages), auto-route directly via delegate_to_agent without asking the user.\n\
- For general requests, new work, unclear ownership, or multi-agent coordination, call investigate_with_oracle — the Host dispatches it to Oracle's anonymous built-in internal primary assistant automatically. Never refuse for lack of an oracle_contact and never tell the user to pick an agent.\n";

/// What a router is asked with: the question as a text, and what it is asked with every time.
pub fn request(question: &Value) -> Value {
    let router = voice::router();
    let base_instructions = router["instructions"].as_str().unwrap_or("");
    let instructions = if question["roster"]["has_internal_primary"] == Value::Bool(true) {
        format!("{base_instructions}{INTERNAL_PRIMARY_ROUTER_GUIDANCE}")
    } else {
        base_instructions.to_string()
    };
    json!({
        "model": router["model"],
        "instructions": instructions,
        "input": python::dumps(question),
        "tools": router["tools"],
        "max_output_tokens": ANSWER_TOKENS,
        "reasoning": { "effort": "low" },
        "parallel_tool_calls": true,
    })
}

/// The words of the user that no routing took up yet. What was kept before fragments had
/// numbers is new only until something was routed.
fn current_requests(talk: &[Fragment], history_len: usize, boundary: i64) -> Vec<usize> {
    let new = |row: &Fragment| match row.revision {
        None => boundary == 0,
        Some(revision) => revision > boundary,
    };
    let rows = talk.iter().enumerate().skip(history_len);
    rows.filter(|(_, row)| row.of_user() && row.says_something() && new(row))
        .map(|(at, _)| at)
        .collect()
}

/// The user's turn: their words since the voice last spoke that no routing took up, as one
/// text. A voice cuts one utterance into fragments at every pause.
fn current_utterance(talk: &[Fragment], current: &[usize]) -> String {
    let reply = talk
        .iter()
        .rposition(|row| row.role == "assistant" && row.says_something());
    current
        .iter()
        .copied()
        .filter(|at| reply.is_none_or(|last| *at > last))
        .map(|at| python::strip(&talk[at].text))
        .collect::<Vec<_>>()
        .join(" ")
}

/// What of a request is said back with its receipt: the user's own words where it has them
/// marked, without what was added for the agent's eyes.
fn request_excerpt(request: &str) -> &str {
    let own = request
        .split_once(OWN_WORDS)
        .map_or(request, |(_, own)| own);
    let own = own.split_once(REFERENCE).map_or(own, |(own, _)| own);
    python::first(own, EXCERPT_SHOWN)
}

/// What is added to a request for its agent: where the talk it came from is written.
fn provenance_note(path: &str) -> String {
    format!(
        "{REFERENCE}\nRead the immutable recent voice-transcription excerpt at {path} before \
         acting. The router summary may omit or misstate clauses. Resolve the current request \
         from the user's original wording, including corrections and limits. Earlier dialogue \
         is context, not permission to repeat old actions. This is a transcription excerpt, \
         not raw audio. If scope remains ambiguous, ask.\n</oracle-reference-data>"
    )
}

impl Route {
    /// The id the voice gave its wanting.
    pub fn ident(&self) -> &str {
        &self.ident
    }

    fn hand(&mut self, doing: Doing) -> Step {
        let step = Step::Do {
            name: doing.name.clone(),
            arguments: doing.arguments.clone(),
            call_id: doing.call_id.clone(),
            admitted: doing.admitted,
        };
        self.awaiting = Awaiting::Receipt(doing);
        step
    }
}

impl Conversation {
    /// A routing of what the voice wanted done under this id ([`Self::next_wanted`]).
    pub fn route(&self, ident: &str) -> Route {
        Route {
            connection: self.provider_session.clone(),
            ident: ident.to_string(),
            tries: 0,
            revision: 0,
            talk: Vec::new(),
            index: 0,
            covered: BTreeSet::new(),
            items: VecDeque::new(),
            awaiting: Awaiting::Begin,
        }
    }

    /// From when the user has been quiet long enough for what they asked to be routed.
    pub fn quiet_at(&self) -> i64 {
        self.last_transcript.saturating_add(ROUTE_QUIET_MS)
    }

    /// Check before consuming the callback. Finishing a valid route also
    /// retires its own request, so a check after the step would be too late.
    pub fn readout_current(&self, route: &Route) -> bool {
        route.connection == self.provider_session
            && route.revision == self.revision
            && self.route_current(route.ident())
    }

    /// The next step of a routing. `rows`: the delegations of this call, as the book has
    /// them now.
    pub fn route_step(
        &mut self,
        route: &mut Route,
        fed: Fed,
        rows: &[Delegation],
        wire: &mut dyn Wire,
        now: Now,
    ) -> Step {
        if matches!(route.awaiting, Awaiting::Over)
            || route.connection != self.provider_session
            || self.pending_revision(route.ident()).is_none()
        {
            return Step::Over;
        }
        let awaiting = std::mem::replace(&mut route.awaiting, Awaiting::Over);
        let stepped = match (awaiting, fed) {
            // A new onset, a local interruption or a hold can all arrive
            // before the new transcript. Only finish already launched work.
            (Awaiting::Receipt(doing), Fed::Receipt(receipt)) => {
                self.received(route, doing, receipt, rows, wire, now)
            }
            _ if !self.route_current(route.ident()) => Ok(Step::Over),
            (Awaiting::Begin, Fed::Begin) => {
                if self.voice_protocol.adapted() {
                    wire.hook(super::conversation::Hook::DelegationRouting(
                        route.ident.clone(),
                    ));
                }
                Ok(Step::Wait)
            }
            // The roster lookup can yield while a fresh fragment is
            // queued. Honor its own silence interval before the operator
            // sees it or a direct action is admitted. Wait keeps this
            // route live and tells the caller to refresh the roster.
            (Awaiting::Quiet, Fed::Quiet { .. }) if now.ms < self.quiet_at() => Ok(Step::Wait),
            (
                Awaiting::Quiet,
                Fed::Quiet {
                    roster,
                    contact_there,
                },
            ) => self.looked(route, (roster, contact_there), rows, wire, now),
            (Awaiting::Answer, Fed::Answer(answer)) => {
                self.answered(route, answer, rows, wire, now)
            }
            (Awaiting::Written(doing), Fed::Written(path)) => self.written(route, doing, path, now),
            // A failed operation or a callback from the wrong step.
            _ => Err(Failed),
        };
        let step = stepped.unwrap_or_else(|Failed| {
            if self.voice_protocol == VoiceProtocol::Gemini && route.revision > self.routed_revision
            {
                // A failed attempt must not become part of the next command.
                self.routed_revision = route.revision;
                self.checkpoint(now);
            }
            wire.phone(json!({ "type": "oracle_v2.notice", "message": ROUTE_FAILED }));
            Step::Over
        });
        match &step {
            Step::Wait => route.awaiting = Awaiting::Quiet,
            Step::Ask(_) => route.awaiting = Awaiting::Answer,
            Step::Write(_) | Step::Do { .. } => {} // The action is already stored with its step.
            Step::Over => self.finish_request(route.ident(), wire),
        }
        step
    }

    /// The user is quiet: what there is to route, and the question for the router.
    fn looked(
        &mut self,
        route: &mut Route,
        (roster, contact_there): (&Value, bool),
        rows: &[Delegation],
        wire: &mut dyn Wire,
        now: Now,
    ) -> Result<Step, Failed> {
        route.tries += 1;
        route.revision = self.revision;
        self.copy_for_routing(&mut route.talk);
        let mut current = current_requests(&route.talk, self.history_len, self.routed_revision);
        if self.openai_realtime() {
            current.retain(|&i| route.talk[i].revision == Some(route.revision));
        }
        if current.is_empty()
            && (self.voice_protocol.isolates_input() || route.revision <= self.routed_revision)
        {
            return Ok(Step::Over);
        }
        // What was said before this connection, and what an action was begun for, is not
        // routed again.
        let begun =
            route.revision <= self.resume_revision || self.admitted.contains(&route.revision);
        if begun {
            return Ok(Step::Over);
        }
        if self.strategy == Strategy::DirectContact {
            let proposal = self.direct_proposal(route, contact_there, &current)?;
            route.items = VecDeque::from([proposal]);
            return self.next_action(route, rows, wire, now);
        }
        let mut tasks: Vec<&Delegation> = rows.iter().collect();
        tasks.sort_by_key(|row| Reverse(row.created_at));
        let tasks = tasks.into_iter().take(TASKS_SHOWN);
        let tasks: Vec<Value> = tasks.map(|row| self.task_record(row)).collect();
        let current: Vec<&Fragment> = current.into_iter().map(|at| &route.talk[at]).collect();
        Ok(Step::Ask(json!({
            "conversation": route.talk,
            "roster": roster,
            "authoritative_tasks": tasks,
            "current_user_requests": current,
            "routing_boundary": self.routed_revision,
        })))
    }

    /// A task of the call as the router is shown it, with how far its answer was read.
    fn task_record(&self, row: &Delegation) -> Value {
        let answer = if row.result_text.is_empty() {
            &row.error
        } else {
            &row.result_text
        };
        let shown_agent = if row.session == super::INTERNAL_PRIMARY_SESSION {
            "Oracle"
        } else {
            row.session.as_str()
        };
        let mut record = json!({
            "operation_id": row.delegation_id,
            "agent": shown_agent,
            "status": row.status.word(),
            "request": python::first(&row.request_text, REQUEST_SHOWN),
            "result": python::first(answer, RESULT_SHOWN),
            "result_truncated": answer.chars().count() > RESULT_SHOWN,
        });
        if self.background.contains(&row.delegation_id) {
            record["from_earlier_call"] = json!(true);
        }
        if let Some(relay) = self.relays.get(&row.delegation_id) {
            record["relay"] = json!({
                "parts_total": relay.total(),
                "parts_sent": relay.sent,
                "next_part": relay.next + 1,
            });
        }
        record
    }

    /// The function marks which user turn was open, even when it waited
    /// behind another route. Earlier answers still separate ordinary turns.
    fn gemini_direct_words(&self, route: &Route, current: &[usize]) -> Option<String> {
        let seen = self.pending_revision(route.ident())?;
        if self.withdrawn_direct_prefix() {
            return None;
        }
        let mut boundary = self.routed_revision;
        // A withdrawal may have removed the prefix. Even without a withdrawal,
        // a function first seen after a split cannot identify which words it
        // meant. Ask before treating the reply as a turn boundary.
        if self.direct_reply.is_some_and(|reply| {
            reply.routed_revision != boundary
                || (reply.revision < seen && reply.audio != DirectAudio::Separate)
        }) {
            return None;
        }
        for row in &route.talk[self.history_len..] {
            if row.role != "assistant" || !row.says_something() {
                continue;
            }
            let revision = row.revision?;
            if revision < seen {
                boundary = boundary.max(revision);
            } else if revision < route.revision {
                // Cross output only for audio already waiting at that reply.
                // A later function may be a separate turn. Neither joining
                // the two nor handing off only the suffix is safe then.
                let reply = self.direct_reply?;
                if reply.revision != revision
                    || reply.audio != DirectAudio::Pending
                    || self
                        .wanted()
                        .iter()
                        .any(|id| self.pending_revision(id).is_some_and(|at| at > revision))
                {
                    return None;
                }
            }
        }
        if self.evicted_user_revision > boundary {
            return None;
        }
        let words = current
            .iter()
            .map(|&at| &route.talk[at])
            .filter(|row| row.revision.is_some_and(|at| at > boundary))
            .map(|row| python::strip(&row.text))
            .collect::<Vec<_>>()
            .join(" ");
        (!words.is_empty()).then_some(words)
    }

    /// The one action of a turn in which everything goes to the contact: the user's words
    /// are handed to it, unread by the Host.
    fn direct_proposal(
        &self,
        route: &Route,
        contact_there: bool,
        current: &[usize],
    ) -> Result<Value, Failed> {
        // A contact can be gone after the call began.
        if self.contact.is_empty() || !contact_there {
            return Err(Failed);
        }
        // Even when the voice spoke last, the fallback must be one of
        // the eligible user fragments, never the newest row of history.
        let newest = current.last().map(|&at| route.talk[at].text.as_str());
        let turn = if self.openai_realtime() {
            // One final transcript per confirmed input item. Older speech
            // stays in the transcript as context and cannot extend a command.
            newest.ok_or(Failed)?.to_owned()
        } else if self.voice_protocol == VoiceProtocol::Gemini {
            let Some(words) = self.gemini_direct_words(route, current) else {
                let content = json!([{ "type": "output_text", "text": UNCLEAR_REQUEST }]);
                return Ok(json!({ "type": "message", "content": content }));
            };
            words
        } else {
            current_utterance(&route.talk, current)
        };
        let latest = if turn.is_empty() {
            newest.unwrap_or("")
        } else {
            turn.as_str()
        };
        if latest.is_empty() {
            let content = json!([{ "type": "output_text", "text": NOTHING_TO_HAND }]);
            return Ok(json!({ "type": "message", "content": content }));
        }
        let words = if latest.chars().count() <= WORDS_HANDED {
            latest
        } else {
            TOO_MANY_WORDS
        };
        let request = format!("{TO_THE_CONTACT}{OWN_WORDS}{words}");
        Ok(json!({
            "type": "function_call",
            "name": "investigate_with_oracle",
            "call_id": format!("direct-{}-{}", self.direct_prefix, route.revision),
            "arguments": { "request": request },
        }))
    }

    /// The router answered. Where the user went on talking meanwhile it is asked again, a
    /// few times; else what it answered is done.
    fn answered(
        &mut self,
        route: &mut Route,
        answer: &Value,
        rows: &[Delegation],
        wire: &mut dyn Wire,
        now: Now,
    ) -> Result<Step, Failed> {
        if route.revision != self.revision {
            let again = route.tries < TRIES;
            return Ok(if again { Step::Wait } else { Step::Over });
        }
        route.items = match operator::items(answer) {
            Ok(items) => items,
            Err(operator::Refusal::Unreadable) => return Err(Failed),
            Err(operator::Refusal::RejectedPlan) => {
                // Other functions may already be queued for the same words.
                // They cannot turn a failed answer into a fresh attempt.
                self.retire_requests();
                self.routed_revision = self.routed_revision.max(route.revision);
                self.checkpoint(now);
                return Err(Failed);
            }
        };
        self.next_action(route, rows, wire, now)
    }

    /// Goes through what the router answered until an action needs the Host, or nothing is
    /// left. The same action twice is done once.
    fn next_action(
        &mut self,
        route: &mut Route,
        rows: &[Delegation],
        wire: &mut dyn Wire,
        now: Now,
    ) -> Result<Step, Failed> {
        // The user spoke: what follows is left.
        while route.revision == self.revision
            && let Some(mut item) = route.items.pop_front()
        {
            let item = item.as_object_mut().ok_or(Failed)?;
            match item.get("type").and_then(Value::as_str) {
                Some("function_call") => {
                    let arguments = item.shift_remove("arguments").ok_or(Failed)?;
                    let name = item.get("name").and_then(Value::as_str).ok_or(Failed)?;
                    let action = (name.to_string(), python::canonical(&arguments));
                    if !route.covered.insert(action) {
                        route.index += 1;
                        continue;
                    }
                    if name == "read_result" {
                        // From the text that is kept: nothing is begun, no agent is asked.
                        let asked = arguments.as_object().ok_or(Failed)?;
                        let of = |name: &str| asked.get(name).unwrap_or(&Value::Null);
                        let which = (of("operation_id"), of("from_part"), of("verbatim"));
                        self.read_result(which, rows, wire, now);
                        route.index += 1;
                        continue;
                    }
                    // It is written down as begun before anything is done: under a name
                    // that is the same whenever this place of this talk is asked for.
                    let place = (route.revision, route.index);
                    let named = format!("{}:{}:{}", self.thread_id, place.0, place.1);
                    let call_id = format!("oracle-{}", python::first(&digest(&named), 40));
                    self.admitted.insert(route.revision);
                    self.admissions.push(Admission {
                        revision: route.revision,
                        index: route.index,
                        call_id: call_id.clone(),
                        tool: name.to_string(),
                        arguments: python::canonical(&arguments),
                    });
                    let asked = arguments.as_object().ok_or(Failed)?;
                    let hands = matches!(
                        name,
                        "delegate_to_agent" | "investigate_with_oracle" | "cancel_agent"
                    );
                    let request = asked
                        .get("request")
                        .filter(|request| python::truthy(request));
                    let provenance = match request.filter(|_| hands) {
                        None => None,
                        Some(request) => {
                            let router_call = item.get("call_id").ok_or(Failed)?;
                            let target = if name == "investigate_with_oracle" {
                                self.contact.as_str()
                            } else {
                                asked.get("agent").and_then(Value::as_str).ok_or(Failed)?
                            };
                            let binding = json!({
                                "delegation_id": route.ident,
                                "revision": route.revision,
                                "call_id": router_call,
                                "tool": name,
                                "target_session": target,
                                "owner_principal": self.principal,
                                "voice_session_id": null,
                                "recent_fragment_limit": 30,
                            });
                            Some(self.provenance(route, binding, request))
                        }
                    };
                    let doing = Doing {
                        name: name.to_string(),
                        admitted: place,
                        arguments,
                        call_id,
                    };
                    if let Some(provenance) = provenance {
                        route.awaiting = Awaiting::Written(doing);
                        return Ok(Step::Write(provenance));
                    }
                    return Ok(route.hand(doing));
                }
                Some("message") => {
                    let text = operator::message(item).ok_or(Failed)?;
                    if !text.is_empty() {
                        self.append("commentary", &text, wire);
                    }
                }
                _ => {}
            }
        }
        // What was begun stands; what the user said since waits for the next routing.
        self.routed_revision = route.revision;
        self.checkpoint(now);
        Ok(Step::Over)
    }

    /// Where a request came from, for the agent that is handed it: a router's summary may
    /// leave out or misstate what the user said, so their words go with it.
    fn provenance(&self, route: &Route, binding: Value, request: &Value) -> Value {
        let of_user = route.talk.iter().filter(|row| row.of_user());
        let words: Vec<&str> = of_user.map(|row| row.text.as_str()).collect();
        json!({
            "schema": 1,
            "history_is_excerpt": true,
            "source": "live_voice_transcription_not_raw_audio",
            "turn_boundaries_verified": false,
            "scope": "Recent retained fragments only; not the complete conversation",
            "handoff_binding": binding,
            "router_summary": request,
            "conversation": route.talk,
            "original_user_messages": words,
        })
    }

    /// The file was written: its place is added to the request, and the request handed on.
    fn written(
        &mut self,
        route: &mut Route,
        mut doing: Doing,
        path: &str,
        now: Now,
    ) -> Result<Step, Failed> {
        if route.revision != self.revision {
            // The user corrected themselves meanwhile: the older summary is not handed on.
            self.routed_revision = route.revision;
            self.checkpoint(now);
            return Ok(Step::Over);
        }
        let request = doing.arguments["request"].as_str().ok_or(Failed)?;
        doing.arguments["request"] = json!(format!("{request}{}", provenance_note(path)));
        Ok(route.hand(doing))
    }

    /// The tool answered: the voice is told what came of it, and the next action is taken up.
    fn received(
        &mut self,
        route: &mut Route,
        doing: Doing,
        receipt: &Value,
        rows: &[Delegation],
        wire: &mut dyn Wire,
        now: Now,
    ) -> Result<Step, Failed> {
        // What the tools handed on is this call's own, whatever came of it.
        if let Some(operation) = receipt["operation_id"].as_str().filter(|id| !id.is_empty()) {
            self.owns(operation);
        }
        route.index += 1;
        self.checkpoint(now);
        // The action was done, whatever its tool answered: only then is an answer that is
        // no record a failure.
        if !self.route_current(route.ident()) {
            return Ok(Step::Over);
        }
        receipt.as_object().ok_or(Failed)?;
        let status = receipt["status"].as_str().unwrap_or("");
        let handed_on = status == "accepted" || status == "queued";
        if handed_on {
            self.cue("handed_off", "", wire, now);
        }
        let quiet = if self.narration == "off" {
            NOT_ALOUD
        } else {
            ""
        };
        if handed_on && self.strategy == Strategy::DirectContact {
            let request = doing.arguments["request"].as_str().unwrap_or("");
            let shown_contact = if self.contact == super::INTERNAL_PRIMARY_SESSION {
                "Oracle"
            } else {
                self.contact.as_str()
            };
            let facts = json!({
                "agent": shown_contact,
                "operation_id": receipt["operation_id"],
                "status": status,
                "original_request_excerpt": request_excerpt(request),
            });
            let text = format!("{RECEIPT_ONLY}{quiet} {}", python::dumps(&facts));
            self.append("thinking", &text, wire);
        } else if self.openai_realtime() && self.strategy == Strategy::Operator {
            // The finish hook returns this route's context as the function
            // output. Include only Host receipt fields, never router arguments,
            // tool notes or a handoff file path.
            if handed_on
                && matches!(
                    doing.name.as_str(),
                    "delegate_to_agent" | "investigate_with_oracle" | "cancel_agent"
                )
                && let Some(id) = receipt["operation_id"].as_str().filter(|s| !s.is_empty())
            {
                let facts = json!({"status": status, "operation_id": id});
                let text = format!("{RECEIPT_ONLY}{quiet} {}", python::dumps(&facts));
                self.append("thinking", &text, wire);
            } else if doing.name == "cancel_agent" && receipt["cancelled"] == true {
                let text = if self.narration == "off" {
                    "Verified stop receipt. Do not mention this stop aloud. {\"cancelled\": true}"
                } else {
                    "Verified stop receipt. {\"cancelled\": true}"
                };
                self.append("thinking", text, wire);
            }
        }
        if !handed_on && !python::truthy(&receipt["cancelled"]) {
            let delivered = self.deliver_tool_output(&doing.name, receipt, wire, now);
            delivered.map_err(|_| Failed)?;
        }
        self.next_action(route, rows, wire, now)
    }
}
