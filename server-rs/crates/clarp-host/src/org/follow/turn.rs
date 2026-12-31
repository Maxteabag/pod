//! One turn about something an agent follows.
//!
//! What is new is read at the organization's server, by the rules by which everything there is
//! read, and put to the agent's model in a turn that has nothing to act with
//! ([`crate::org::rooms::turn`]). Whose words it reads there decides what may be done for it.
//! Whether any of it matters is for the model to say: of a turn that answers with nothing nobody
//! hears.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use clarp_kernel::artifacts::history::InOrg;
use clarp_org::follow::{By, Placed, Span, To, Wakes};
use clarp_org::{DEFAULT_MAX_HOPS, Outside, RoomAction, audit_signals, made_by, scrub_egress};
use serde_json::{Value, json};

use super::note::{self, Note, Said};
use super::words::{Call, Change, Step, followed};
use super::{Following, Subscription, change, one};
use crate::agent::Unavailable;
use crate::edge::App;
use crate::fleet::Member;
use crate::org::artifacts::{self, Changed};
use crate::org::audit::{self, Entry};
use crate::org::members::Membership;
use crate::org::rooms::acts::{About, Among, Hands};
use crate::org::rooms::approval::{self, Cause, LOOK_TWICE};
use crate::org::rooms::mind::Mind;
use crate::org::rooms::turn::{At, Behind, Part, mentioned, talk};
use crate::org::rooms::{self, Seat};
use crate::org::routes::beside;
use crate::org::server::{OrgRefusal, SIGN_IN_REFUSED};

/// What the organization calls the transcript of a call.
const TRANSCRIPT: &str = "call_transcript";

/// What came of a look at the next thing that waits.
pub(super) enum Look {
    /// It was looked at, and there may be more.
    Done,
    /// It could not be read now. The others are looked at first.
    Later,
    /// Nothing waits, or the agent is not to be woken.
    Nothing,
}

/// What waits to be looked at.
enum Waits {
    Artifact(String, Span),
    Call(String),
}

/// Looks at the next thing that waits, but for those that are left for `later`.
pub(super) async fn next(
    app: &App,
    id: &str,
    later: &mut BTreeSet<String>,
) -> Result<Look, OrgRefusal> {
    let Some(now) = Now::of(app, id).await? else {
        return Ok(Look::Nothing);
    };
    let memory = &now.of.memory;
    let call = memory.next_call(later).map(|call| Waits::Call(call.to_owned()));
    let artifact = || memory.next(later).map(|(id, span)| Waits::Artifact(id.to_owned(), span));
    let Some(waits) = call.or_else(artifact) else {
        return Ok(Look::Nothing);
    };
    if let Some(until) = app.org.follows().waits(&now.of.agent_id) {
        let why = "it was woken as often as it is in an hour: what is new waits";
        now.notes(app, now.entry("too_many").detail(why)).await;
        tokio::time::sleep(until).await;
        return Ok(Look::Done);
    }
    let looked = match &waits {
        Waits::Artifact(id, span) => now.at_an_artifact(app, id, *span).await,
        Waits::Call(id) => now.at_a_call(app, id).await,
    };
    match looked {
        Ok(()) => Ok(Look::Done),
        Err(why) if why.away() || why.code == SIGN_IN_REFUSED => Err(why),
        Err(why) => {
            let (Waits::Artifact(id, _) | Waits::Call(id)) = &waits;
            if why.passing() {
                later.insert(id.clone());
                return Ok(Look::Later);
            }
            // It will not be another time either.
            change(app, &now.of.id, |of| match &waits {
                Waits::Artifact(id, span) => of.memory.is_past(id, span.now),
                Waits::Call(id) => of.memory.is_past_call(id),
            })
            .await?;
            now.notes(app, now.entry("failed").detail(&why.to_string())).await;
            Ok(Look::Done)
        }
    }
}

/// A subscription as it stands now, where its agent can be woken.
struct Now {
    of: Subscription,
    agent: Arc<Member>,
    org: Arc<Membership>,
    /// Its place in the room, where it is a room that it follows.
    seat: Option<Seat>,
}

/// Something new, as a turn is given it, and what the Host knows of it.
struct News {
    /// What the owner is told of it: ids alone.
    named: Value,
    /// It in the Host's words.
    what: String,
    /// The artifact it is, or the one that a call is kept as.
    artifact_id: String,
    /// What the model is given to read.
    asked: String,
    /// Who made it last.
    who: String,
    /// The least trusted of everybody whose words it has.
    from: Outside,
    signals: Vec<&'static str>,
    among: Among,
    about: Option<About>,
}

impl Now {
    /// `None`: it is not followed any more, or its agent is not to be woken now.
    async fn of(app: &App, id: &str) -> Result<Option<Self>, OrgRefusal> {
        let Some(of) = one(app, id).await? else {
            return Ok(None);
        };
        let org = app.org.reach(&of.org_id).filter(|org| !org.has_left());
        let agent = rooms::works_there(app, &of.agent_id, &of.org_id);
        let (Some(org), Some(agent)) = (org, agent) else {
            return Ok(None);
        };
        // Its organization's rules may only be on their way, as when the Host has just begun.
        if let Some(why) = app.governing(agent.record.org_id.as_deref()).unready() {
            return Err(OrgRefusal { status: 503, ..why });
        }
        let seat = match &of.to {
            To::Room(room_id) => {
                let seat = rooms::seat_in(app, &of.org_id, room_id, &of.agent_id).await?;
                // Who was halted there looks at nothing of it until they go on.
                let Some(seat) = seat.filter(|seat| seat.memory.stopped.is_none()) else {
                    return Ok(None);
                };
                Some(seat)
            }
            To::Artifact(_) | To::Scope(_) => None,
        };
        Ok(Some(Self {
            of,
            agent,
            org,
            seat,
        }))
    }

    fn persona(&self) -> &str {
        &self.agent.record.persona
    }

    fn max_hops(&self) -> u64 {
        self.seat.as_ref().map_or(DEFAULT_MAX_HOPS, |seat| seat.max_hops)
    }

    fn followed(&self) -> String {
        followed(&self.of.to, self.seat.as_ref().map_or("", |seat| &seat.room_name))
    }

    fn entry(&self, kind: &str) -> Entry {
        Entry::by_hand(kind, self.of.room_id(), "").agent(&self.of.agent_id)
    }

    /// The same about something new.
    fn entry_of(&self, kind: &str, news: &News) -> Entry {
        Entry {
            artifact_id: news.artifact_id.clone(),
            from: news.who.clone(),
            signals: news.signals.iter().map(ToString::to_string).collect(),
            ..self.entry(kind).tier(news.from.tier())
        }
    }

    async fn notes(&self, app: &App, entry: Entry) {
        audit::note(app, &self.of.org_id, entry).await;
    }

    /// Among whom a turn about something under this scope is. In a room that is whoever is there.
    fn among(&self, scope: &str) -> Among {
        if let Some(seat) = &self.seat {
            return Among::of_seat(seat);
        }
        // What somebody keeps to themselves, or lets some read, is nobody else's to be told of.
        let shared = scope == "org" || scope.starts_with("group:") || scope.starts_with("room:");
        Among {
            room_id: None,
            scopes: shared.then(|| scope.to_owned()).into_iter().collect(),
            publishes: if shared { scope } else { "private" }.to_owned(),
        }
    }

    /// What the owner and the record are told of something new.
    fn named(&self, more: Value, user_id: &str) -> Value {
        let mut named = json!({ "org_id": self.of.org_id, "subscription_id": self.of.id });
        if let Some(seat) = &self.seat {
            named["room_id"] = json!(seat.room_id);
        }
        named["from_user_id"] = json!(user_id);
        if let (Value::Object(named), Value::Object(more)) = (&mut named, more) {
            named.extend(more);
        }
        named
    }

    // ---- an artifact -------------------------------------------------------------------------------

    /// Whose change it is, for whether the agent is woken for it.
    fn by(&self, made: &InOrg) -> By {
        let its_name = made.agent == artifacts::told_as(self.persona());
        match made.agent.trim() {
            "" => By::Person,
            _ if its_name && made.user_id == self.org.joined().user_id => By::Itself,
            _ => By::Agent,
        }
    }

    async fn at_an_artifact(&self, app: &App, id: &str, span: Span) -> Result<(), OrgRefusal> {
        let of = &self.of;
        let there = artifacts::open_to(app, &self.org, &of.agent_id, id).await?;
        let group = self.seat.as_ref().and_then(|seat| seat.group_slug.as_deref());
        let is_followed = |there: &Value| {
            let placed = Placed {
                id,
                scope: there["scope"].as_str().unwrap_or_default(),
                from_room: there["source_room_id"].as_str(),
            };
            of.to.has(&placed, group)
        };
        let Some(there) = there.filter(is_followed) else {
            change(app, &of.id, |of| of.memory.is_none_of_it(id)).await?;
            return Ok(());
        };
        if self.seat.is_some() && there["artifact_kind"] == TRANSCRIPT {
            // It is looked at as its call's, once that is over.
            let revision = there["revision"].as_u64().unwrap_or(span.now);
            change(app, &of.id, |of| of.memory.is_past(id, revision)).await?;
            return Ok(());
        }
        let changed = artifacts::since(app, &self.org, id, there, span.seen).await?;
        let made = changed.made.iter().map(|made| (made.by.revision, self.by(&made.by))).collect();
        let what = What::Artifact {
            id: id.to_owned(),
            revision: changed.revision,
            made,
        };
        let wakes = what.wakes(&mut of.memory.clone(), self.max_hops());
        if wakes != Wakes::Yes {
            change(app, &of.id, |of| what.is_past(&mut of.memory, self.max_hops())).await?;
            if wakes == Wakes::HopLimit {
                let mut entry = self.entry("hop_limit");
                id.clone_into(&mut entry.artifact_id);
                self.notes(app, entry).await;
            }
            return Ok(());
        }
        let news = self.what_changed(id, span.seen, changed).await?;
        self.talks(app, news, what).await
    }

    async fn what_changed(
        &self,
        id: &str,
        seen: u64,
        changed: Changed,
    ) -> Result<News, OrgRefusal> {
        let Changed {
            there,
            revision,
            words,
            before,
            made,
            writers,
        } = changed;
        let mut everybody: BTreeSet<String> = made.iter().map(|made| made.by.user_id.clone()).collect();
        let all_known = writers.is_some();
        everybody.extend(writers.into_iter().flatten());
        let writers = Writers::of(&self.org, everybody).await?;
        let steps: Vec<Step> = made
            .iter()
            .map(|made| Step {
                revision: made.by.revision,
                who: writers.names(&made.by),
                restored_from: made.restored_from,
            })
            .collect();
        let asked = Change {
            id,
            seen,
            revision,
            steps: &steps,
            before: before.as_deref(),
            now: &words,
        };
        let last = made.last().map(|made| made.by.user_id.as_str()).unwrap_or_default();
        Ok(News {
            named: self.named(json!({ "artifact_id": id, "revision": revision }), last),
            what: format!("the artifact {id}, at revision {revision}"),
            artifact_id: id.to_owned(),
            asked: asked.in_words(),
            who: steps.last().map(|step| step.who.clone()).unwrap_or_default(),
            from: if all_known { writers.least() } else { Outside::Guest },
            signals: audit_signals(&words),
            among: self.among(there["scope"].as_str().unwrap_or_default()),
            about: Some(About {
                id: id.to_owned(),
                there,
            }),
        })
    }

    // ---- a transcript ------------------------------------------------------------------------------

    async fn at_a_call(&self, app: &App, call_id: &str) -> Result<(), OrgRefusal> {
        let (org, path) = (self.org.clone(), format!("/v1/calls/{call_id}/transcript"));
        let told = match beside(move || org.server().get(&path)).await {
            // Somebody took it away meanwhile, or it was never for this member.
            Err(why) if matches!(why.status, 403 | 404 | 410) => Value::Null,
            told => told?,
        };
        let id = told["artifact_id"].as_str().and_then(clarp_org::artifact_id);
        // It is read as what it is: an artifact of the room's.
        let there = match &id {
            Some(id) => artifacts::open_to(app, &self.org, &self.of.agent_id, id).await?,
            None => None,
        };
        let (Some(id), Some(there)) = (id, there) else {
            change(app, &self.of.id, |of| of.memory.is_past_call(call_id)).await?;
            return Ok(());
        };
        let speakers = told["speakers"].as_array().cloned().unwrap_or_default();
        let text = |row: &Value, name: &str| row[name].as_str().unwrap_or_default().to_owned();
        let ids = speakers.iter().map(|speaker| text(speaker, "user_id")).collect();
        let writers = Writers::of(&self.org, ids).await?;
        let named = |speaker: &Value| {
            let from = writers.from(&text(speaker, "user_id"));
            made_by(&text(speaker, "display_name"), None, from)
        };
        let names: Vec<String> = speakers.iter().map(named).collect();
        let transcript = artifacts::in_words(app, &self.org, &id, &there).await?;
        let asked = Call {
            id: call_id,
            artifact_id: &id,
            partial: told["state"] == "partial",
            speakers: &names,
            transcript: &transcript,
        };
        let revision = there["revision"].as_u64().unwrap_or(1);
        let more = json!({ "call_id": call_id, "artifact_id": id, "revision": revision });
        let news = News {
            named: self.named(more, ""),
            what: format!("the transcript of the call {call_id}"),
            asked: asked.in_words(),
            who: names.join(", "),
            from: writers.least(),
            signals: audit_signals(&transcript),
            among: self.among(there["scope"].as_str().unwrap_or_default()),
            about: None,
            artifact_id: id.clone(),
        };
        let what = What::Call {
            id: call_id.to_owned(),
            artifact_id: id,
            revision,
        };
        self.talks(app, news, what).await
    }

    // ---- the turn ----------------------------------------------------------------------------------

    /// What the owner is asked on behalf of something new.
    fn cause(&self, news: &News) -> Cause<'_> {
        let (persona, org_id) = (self.persona(), &self.of.org_id);
        let mut context = format!(
            "Asked for in a turn about {}. {persona} follows {} in {org_id}. Nothing has been \
             done, and nobody there sees this card. If you allow it, {persona} does exactly this \
             once, in its own chat and with its own tools.",
            news.what,
            self.followed(),
        );
        if let Some(seat) = &self.seat {
            context.push_str(&format!(
                " What is to be said in the room afterwards goes out with: pod-admin org room \
                 send --org {org_id} --room {} --text \"...\"",
                seat.room_id
            ));
        }
        if !news.signals.is_empty() {
            context.push_str(LOOK_TWICE);
        }
        let mut named = news.named.clone();
        named["signals"] = json!(news.signals);
        Cause {
            org_id,
            agent: &self.agent,
            from: (approval::CHANGE, named),
            same: &["subscription_id"],
            title: format!("{persona} wants something done after a change by {}", news.who),
            question: format!("Have {persona} do this?"),
            context,
            reference_id: news.artifact_id.clone(),
            entry: self.entry_of("asked_owner", news),
            in_a_room: self.seat.is_some(),
        }
    }

    /// Has the agent's model answer to something new, and brings what it answers to where it
    /// belongs.
    async fn talks(&self, app: &App, mut news: News, what: What) -> Result<(), OrgRefusal> {
        if !app.org.follows().takes_a_turn(&self.of.agent_id) {
            // Something else that it follows took the last one there was.
            return Ok(());
        }
        let joined = self.org.joined();
        let part = Part {
            agent: self.persona(),
            owner: &joined.display_name,
            organization: match joined.org_name.trim() {
                "" => &joined.org_id,
                name => name,
            },
            at: At::Change {
                follows: self.followed(),
                room: self.seat.as_ref().map(|seat| seat.room_name.as_str()),
            },
            brief: &self.of.brief,
        };
        let hands = Hands {
            app,
            member: self.org.clone(),
            agent: self.persona(),
            among: news.among.clone(),
            about: news.about.take(),
            done: Vec::new(),
        };
        let shown = Shown {
            app,
            of: self,
            what,
            kept: None,
        };
        let mut behind = Behind::Subscription {
            hands,
            cause: self.cause(&news),
            shown,
        };
        let asked = std::mem::take(&mut news.asked);
        let said = match Mind::of(app, &self.agent.record).await {
            Ok(mind) => talk(app, &mind, &part, news.from, asked, &mut behind).await,
            Err(why) => Err(why),
        };
        let Behind::Subscription { hands, mut shown, .. } = behind else {
            return Ok(());
        };
        let reply = match said {
            Ok(reply) => reply,
            // The next change shows it this one too.
            Err(why) => {
                shown.is_past().await?;
                self.notes(app, self.entry_of("failed", &news).detail(&why)).await;
                String::new()
            }
        };
        self.brings(app, &news, reply.trim(), hands.done, shown).await
    }

    /// Says in the room what is to be said there, and shows the owner what the turn wrote.
    async fn brings(
        &self,
        app: &App,
        news: &News,
        reply: &str,
        done: Vec<(String, RoomAction)>,
        mut shown: Shown<'_>,
    ) -> Result<(), OrgRefusal> {
        let Some(hops) = shown.keeps().await? else {
            // Whoever ended it while the model was thinking ended this too.
            return Ok(());
        };
        if reply.is_empty() && done.is_empty() {
            if shown.failed() {
                return Ok(());
            }
            // Without the one it was about, but where that looked like an attack: however many
            // call for no word, they are one entry.
            let entry = match news.signals.is_empty() {
                true => self.entry("said_nothing"),
                false => self.entry_of("said_nothing", news),
            };
            self.notes(app, entry).await;
            return Ok(());
        }
        let said = match &self.seat {
            _ if reply.is_empty() => None,
            None => {
                self.notes(app, self.entry_of("answered", news)).await;
                Some(Said::ToTheOwner(reply.to_owned()))
            }
            Some(seat) => Some(self.says(app, seat, news, reply, &done, hops).await?),
        };
        let note = Note {
            org_id: &self.of.org_id,
            named: &news.named,
            what: &news.what,
            who: &news.who,
            said,
            done: &done,
        };
        note::show(&self.agent, &note).await;
        Ok(())
    }

    async fn says(
        &self,
        app: &App,
        seat: &Seat,
        news: &News,
        reply: &str,
        done: &[(String, RoomAction)],
        hops: u64,
    ) -> Result<Said, OrgRefusal> {
        let clean = scrub_egress(reply);
        let mut shows = vec![&news.artifact_id];
        for (id, _) in done {
            if !shows.contains(&id) {
                shows.push(id);
            }
        }
        let message = json!({
            "body": clean.scrubbed,
            "from_agent": self.persona(),
            "mentions": mentioned(&clean.scrubbed),
            "hop_count": hops + 1,
            "artifacts": shows,
        });
        let path = format!("/v1/rooms/{}/messages", seat.room_id);
        let server = self.org.server();
        let entry = |kind: &str| self.entry_of(kind, news);
        let (entry, failed) = match beside(move || server.post(&path, &message)).await {
            Ok(_) if clean.redactions_count > 0 => {
                let taken = clean.redacted_categories.join(", ");
                (entry("answered").detail(&format!("taken out: {taken}")), None)
            }
            Ok(_) => (entry("answered"), None),
            Err(why) => (entry("failed").detail(&why.to_string()), Some(why.message)),
        };
        self.notes(app, entry).await;
        Ok(Said::InARoom {
            room: seat.room_name.clone(),
            reply: clean.scrubbed,
            failed,
        })
    }
}

/// Everybody whose words a turn is given, by their ids there, as the organization knows them.
struct Writers(BTreeMap<String, Outside>);

impl Writers {
    async fn of(org: &Arc<Membership>, ids: BTreeSet<String>) -> Result<Self, OrgRefusal> {
        let org = org.clone();
        beside(move || {
            let server = org.server();
            let known = ids.into_iter().map(|id| {
                let from = match clarp_org::artifact_id(&id).filter(|plain| *plain == id) {
                    None => Outside::Guest,
                    Some(plain) => match server.get(&format!("/v1/members/{plain}")) {
                        // Whom its server does not tell this member of is nobody to be trusted.
                        Err(why) if matches!(why.status, 403 | 404) => Outside::Guest,
                        member => Outside::of_role(member?["role"].as_str().unwrap_or_default()),
                    },
                };
                Ok((id, from))
            });
            known.collect::<Result<_, OrgRefusal>>().map(Self)
        })
        .await
    }

    fn from(&self, user_id: &str) -> Outside {
        self.0.get(user_id).copied().unwrap_or(Outside::Guest)
    }

    /// Who made a revision, in words.
    fn names(&self, made: &InOrg) -> String {
        made_by(&made.name, Some(made.agent.as_str()), self.from(&made.user_id))
    }

    /// The least trusted of them. Nobody at all is a guest.
    fn least(&self) -> Outside {
        self.0.values().copied().reduce(Outside::and).unwrap_or(Outside::Guest)
    }
}

/// What a turn is about, as its subscription remembers it.
enum What {
    Artifact {
        id: String,
        revision: u64,
        /// Who made which revision since the agent was shown it.
        made: Vec<(u64, By)>,
    },
    Call {
        id: String,
        artifact_id: String,
        revision: u64,
    },
}

impl What {
    fn wakes(&self, memory: &mut Following, max_hops: u64) -> Wakes {
        match self {
            Self::Artifact { id, made, .. } => memory.counts(id, made, max_hops),
            Self::Call { .. } => Wakes::Yes,
        }
    }

    /// It is not looked at any more, and the agent was not shown it.
    fn is_past(&self, memory: &mut Following, max_hops: u64) {
        self.wakes(memory, max_hops);
        match self {
            Self::Artifact { id, revision, .. } => memory.is_past(id, *revision),
            Self::Call { id, .. } => memory.is_past_call(id),
        }
    }

    /// The agent was shown it. What people said to each other is a person's doing.
    fn is_shown(&self, memory: &mut Following, max_hops: u64) {
        self.wakes(memory, max_hops);
        match self {
            Self::Artifact { id, revision, .. } => memory.saw(id, *revision),
            Self::Call { id, artifact_id, revision } => {
                memory.a_person_acted();
                memory.is_past_call(id);
                memory.saw(artifact_id, *revision);
            }
        }
    }
}

/// What an agent is shown, and whether that is written down: once, and before anything goes out
/// for it, so that a Host that ends in between does not do it again.
pub(in crate::org) struct Shown<'a> {
    app: &'a App,
    of: &'a Now,
    what: What,
    kept: Option<Kept>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kept {
    /// With so many changes in a row by agents, this one among them.
    Shown(u64),
    /// The turn came to nothing.
    Past,
    /// It is not followed any more.
    Gone,
}

impl Shown<'_> {
    /// Writes it down where it was not. `None`: the agent does not follow it any more.
    async fn keeps(&mut self) -> Result<Option<u64>, Unavailable> {
        let kept = match self.kept {
            Some(kept) => kept,
            None => {
                let (what, max_hops) = (&self.what, self.of.max_hops());
                let shown = |of: &mut Subscription| {
                    what.is_shown(&mut of.memory, max_hops);
                    of.memory.hops()
                };
                let hops = change(self.app, &self.of.of.id, shown).await?;
                hops.map_or(Kept::Gone, Kept::Shown)
            }
        };
        self.kept = Some(kept);
        Ok(match kept {
            Kept::Shown(hops) => Some(hops),
            Kept::Past => Some(0),
            Kept::Gone => None,
        })
    }

    /// Whether what goes out for it may go out.
    pub(in crate::org) async fn is_kept(&mut self) -> bool {
        match self.keeps().await {
            Ok(kept) => kept.is_some(),
            Err(why) => {
                self.app.fleet.unkept(super::KIND, &why.0);
                false
            }
        }
    }

    /// The turn failed. What it did before that it did for what it was shown.
    async fn is_past(&mut self) -> Result<(), Unavailable> {
        if self.kept.is_some() {
            return Ok(());
        }
        let (what, max_hops) = (&self.what, self.of.max_hops());
        change(self.app, &self.of.of.id, |of| what.is_past(&mut of.memory, max_hops)).await?;
        self.kept = Some(Kept::Past);
        Ok(())
    }

    fn failed(&self) -> bool {
        self.kept == Some(Kept::Past)
    }
}
