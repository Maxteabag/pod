//! One turn about something an agent follows.
//!
//! What is new is read at the organization's server, by the rules by which everything there is
//! read, and put to the agent's model in a turn that has nothing to act with
//! ([`crate::org::rooms::turn`]). Whose words it reads there decides what may be done for it.
//! Whether any of it matters is for the model to say: of a turn that answers with nothing nobody
//! hears.

use std::collections::BTreeSet;
use std::sync::Arc;

use clarp_kernel::artifacts::history::InOrg;
use clarp_kernel::turn_error::Said as InBoth;
use clarp_org::follow::{By, Placed, Span, To, Wakes};
use clarp_org::{DEFAULT_MAX_HOPS, Outside, RoomAction, audit_signals, made_by, sha256_hex};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::note::{self, Note, Said};
use super::shown::{Shown, What};
use super::words::{Call, Change, Step, followed};
use super::writers::Writers;
use super::{Subscription, change, limit, one};
use crate::edge::App;
use crate::fleet::Member;
use crate::org::artifacts::{self, Changed, Rooms};
use crate::org::audit::{self, Entry};
use crate::org::members::Membership;
use crate::org::rooms::acts::{About, Among, Hands};
use crate::org::rooms::approval::{self, Cause};
use crate::org::rooms::mind::Mind;
use crate::org::rooms::turn::{At, Behind, Part, mentioned, talk};
use crate::org::rooms::{self, Post, Seat};
use crate::org::routes::beside;
use crate::org::says::{Came, LOOK_TWICE, Somebody, everybody, in_quotes};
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

/// Looks at the next thing that waits, but for those that are left for `later`. Where its agent has
/// no turn left in this hour it is waited for one; `anew` has that looked at once more.
pub(super) async fn next(
    app: &App,
    id: &str,
    later: &mut BTreeSet<String>,
    anew: &Notify,
) -> Result<Look, OrgRefusal> {
    let Some(now) = Now::of(app, id).await? else {
        return Ok(Look::Nothing);
    };
    let memory = &now.of.memory;
    let call = memory
        .next_call(later)
        .map(|call| Waits::Call(call.to_owned()));
    let artifact = || {
        memory
            .next(later)
            .map(|(id, span)| Waits::Artifact(id.to_owned(), span))
    };
    let Some(waits) = call.or_else(artifact) else {
        return Ok(Look::Nothing);
    };
    if limit::had_to_wait(app, &now.of, anew).await? {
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
            now.notes(app, now.entry("failed").detail(&why.to_string()))
                .await;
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
    /// It in the Host's words, by its ids.
    what: String,
    /// What its owner reads of it in place of that.
    of: Of,
    /// The artifact it is, or the one that a call is kept as.
    artifact_id: String,
    /// What the record says of where that is kept and when it was made.
    kept: Entry,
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

/// Something new, as the agent's owner knows it.
enum Of {
    /// An artifact, by what it is called, at this revision, and who made that.
    Artifact(String, u64, Somebody),
    /// A call, and who spoke in it.
    Call(Vec<Somebody>),
}

impl Of {
    fn words(&self) -> String {
        match self {
            Self::Artifact(called, revision, _) => {
                format!("{}, revision {revision}", in_quotes(called).en)
            }
            Self::Call(_) => "the transcript of a call".to_owned(),
        }
    }

    /// Whose words it has.
    fn by(&self) -> InBoth {
        match self {
            Self::Artifact(_, _, who) => who.surely(),
            Self::Call(speakers) => {
                let speakers: Vec<InBoth> = speakers.iter().map(Somebody::surely).collect();
                everybody(&speakers)
            }
        }
    }

    fn came(&self) -> Came<'_> {
        match self {
            Self::Artifact(called, _, who) => Came::Change {
                artifact: Some(called),
                who,
            },
            Self::Call(_) => Came::Call,
        }
    }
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

    async fn is_still(app: &App, id: &str) -> bool {
        // What cannot be read just now may be as it was.
        !matches!(Self::of(app, id).await, Ok(None))
    }

    fn persona(&self) -> &str {
        &self.agent.record.persona
    }

    /// What it is called where it speaks.
    fn name(&self) -> &str {
        let seat = self.seat.as_ref();
        seat.map_or(self.persona(), |seat| seat.name_of(&self.agent.record))
    }

    fn followed(&self) -> String {
        followed(
            &self.of.to,
            self.seat.as_ref().map_or("", |seat| &seat.room_name),
        )
    }

    fn entry(&self, kind: &str) -> Entry {
        Entry::by_hand(kind, self.of.room_id(), "").agent(&self.of.agent_id)
    }

    /// The same about this artifact, as its server has it. What is a room's is told to whoever is
    /// told of that room, also where the agent follows the artifact and not the room.
    fn entry_at(&self, kind: &str, id: &str, there: &Value) -> Entry {
        let mut entry = self.entry(kind);
        let scope = there["scope"].as_str().unwrap_or_default();
        if let Some(room_id) = scope.strip_prefix("room:")
            && entry.room_id.is_empty()
        {
            room_id.clone_into(&mut entry.room_id);
        }
        Entry {
            artifact_id: id.to_owned(),
            made_at_ms: there["updated_at"].as_i64(),
            ..entry
        }
    }

    /// The same about something new.
    fn entry_of(&self, kind: &str, news: &News) -> Entry {
        Entry {
            kind: kind.to_owned(),
            from: news.who.clone(),
            signals: news.signals.iter().map(ToString::to_string).collect(),
            ..news.kept.clone().tier(news.from.tier())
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

    /// The rooms whose files are told of in a turn about this artifact.
    async fn rooms(&self, app: &App, there: &Value) -> Result<Rooms, OrgRefusal> {
        let among = self.among(there["scope"].as_str().unwrap_or_default());
        let rooms = among.rooms(app, &self.of.org_id, &self.of.agent_id);
        Ok(rooms.await?)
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

    /// How many changes in a row by agents there are to be before a person has a part in it again:
    /// as many as the room has answers, where it is one's and the agent sits there. Its owner may
    /// have said how many; what a room has is for all who are in it, and stays the most there.
    async fn max_hops(&self, app: &App, there: &Value) -> Result<u64, OrgRefusal> {
        let (org_id, agent_id) = (&self.of.org_id, &self.of.agent_id);
        let scope = there["scope"].as_str().unwrap_or_default();
        let in_a_room = match (&self.seat, scope.strip_prefix("room:")) {
            (Some(seat), _) => Some(seat.max_hops),
            (None, Some(room_id)) => {
                let seat = rooms::seat_in(app, org_id, room_id, agent_id).await?;
                seat.map(|seat| seat.max_hops)
            }
            (None, None) => None,
        };
        let own = limit::of(app, org_id, agent_id).await?.max_hops;
        Ok(match (own, in_a_room) {
            (Some(own), Some(most)) => own.min(most),
            (own, most) => own.or(most).unwrap_or(DEFAULT_MAX_HOPS),
        })
    }

    async fn at_an_artifact(&self, app: &App, id: &str, span: Span) -> Result<(), OrgRefusal> {
        let of = &self.of;
        let there = artifacts::open_to(app, &self.org, &of.agent_id, id).await?;
        let group = self
            .seat
            .as_ref()
            .and_then(|seat| seat.group_slug.as_deref());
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
        let rooms = self.rooms(app, &there).await?;
        let changed = artifacts::since(app, &self.org, rooms, (id, there), span.seen).await?;
        let made = changed
            .made
            .iter()
            .map(|made| (made.by.revision, self.by(&made.by)))
            .collect();
        let what = What::Artifact {
            id: id.to_owned(),
            revision: changed.revision,
            made,
            max_hops: self.max_hops(app, &changed.there).await?,
        };
        let wakes = what.wakes(&mut of.memory.clone());
        if wakes != Wakes::Yes {
            change(app, &of.id, |of| what.is_past(&mut of.memory)).await?;
            if wakes == Wakes::HopLimit {
                let entry = self.entry_at("hop_limit", id, &changed.there);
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
        let mut everybody: BTreeSet<String> =
            made.iter().map(|made| made.by.user_id.clone()).collect();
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
        let last = made
            .last()
            .map(|made| made.by.user_id.as_str())
            .unwrap_or_default();
        Ok(News {
            named: self.named(json!({ "artifact_id": id, "revision": revision }), last),
            what: format!("the artifact {id}, at revision {revision}"),
            of: Of::Artifact(
                there["title"].as_str().unwrap_or_default().to_owned(),
                revision,
                made.last().map_or_else(
                    || Somebody::new("", None, Outside::Guest),
                    |made| writers.somebody(&made.by),
                ),
            ),
            artifact_id: id.to_owned(),
            kept: self.entry_at("", id, &there),
            asked: asked.in_words(),
            who: steps
                .last()
                .map(|step| step.who.clone())
                .unwrap_or_default(),
            from: if all_known {
                writers.least()
            } else {
                Outside::Guest
            },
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
        let id = told["artifact_id"]
            .as_str()
            .and_then(clarp_org::artifact_id);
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
        let ids = speakers
            .iter()
            .map(|speaker| text(speaker, "user_id"))
            .collect();
        let writers = Writers::of(&self.org, ids).await?;
        let of = |speaker: &Value| {
            let from = writers.from(&text(speaker, "user_id"));
            (text(speaker, "display_name"), from)
        };
        let speakers: Vec<(String, Outside)> = speakers.iter().map(of).collect();
        let named = |(name, from): &(String, Outside)| made_by(name, None, *from);
        let names: Vec<String> = speakers.iter().map(named).collect();
        let somebody = |(name, from): &(String, Outside)| Somebody::new(name, None, *from);
        let rooms = self.rooms(app, &there).await?;
        let transcript = artifacts::in_words(app, &self.org, rooms, &id, &there).await?;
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
            of: Of::Call(speakers.iter().map(somebody).collect()),
            asked: asked.in_words(),
            who: names.join(", "),
            from: writers.least(),
            signals: audit_signals(&transcript),
            among: self.among(there["scope"].as_str().unwrap_or_default()),
            about: None,
            kept: self.entry_at("", &id, &there),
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
    fn cause<'a>(&'a self, news: &'a News) -> Cause<'a> {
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
            came: news.of.came(),
            suspect: !news.signals.is_empty(),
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
        let agent_id = &self.of.agent_id;
        let most = limit::of(app, &self.of.org_id, agent_id).await?.turns();
        if !app.org.follows().takes_a_turn(agent_id, most) {
            // Something else that it follows took the last one there was.
            return Ok(());
        }
        let joined = self.org.joined();
        let part = Part {
            agent: self.name(),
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
            older: None,
            app,
            member: self.org.clone(),
            agent: self.persona(),
            agent_id: &self.agent.record.agent_id,
            among: news.among.clone(),
            about: news.about.take(),
            done: Vec::new(),
        };
        let shown = Shown::new(app, &self.of.id, what);
        let asked = std::mem::take(&mut news.asked);
        let mut behind = Behind::Subscription {
            hands,
            cause: self.cause(&news),
            shown,
        };
        let full = self.org.room_full_access(crate::features::package_control::managed(app));
        let said = if full && news.from == Outside::Member {
            let scope = self.seat.as_ref().map_or_else(|| self.of.id.clone(), |s| s.key());
            let still = || async {
                app.org.room_full_access(app, &self.of.org_id) && Self::is_still(app, &self.of.id).await
            };
            rooms::full_access::at_a_change(app, &self.agent, &self.of.org_id, &scope, &self.of.id, &part, asked, &mut behind, still).await
        } else {
            match Mind::of(app, &self.agent.record).await {
                Ok(mind) => talk(app, &mind, &part, news.from, asked, &mut behind).await,
                Err(why) => Err(why),
            }
        };
        let Behind::Subscription {
            hands, mut shown, ..
        } = behind
        else {
            return Ok(());
        };
        let reply = match said {
            Ok(reply) => reply,
            // The next change shows it this one too.
            Err(why) => {
                shown.is_past().await?;
                self.notes(app, self.entry_of("failed", &news).detail(&why))
                    .await;
                String::new()
            }
        };
        self.brings(app, &news, reply.trim(), hands.done, shown)
            .await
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
            Some(seat) => match self.says(app, seat, news, reply, &done, hops).await {
                Some(said) => Some(said),
                // It was ended before that was there.
                None => return Ok(()),
            },
        };
        let by = news.of.by();
        let note = Note {
            org_id: &self.of.org_id,
            org: app.org.called(&self.of.org_id),
            named: &news.named,
            what: &news.what,
            called: &news.of.words(),
            by: &by.en,
            said,
            done: &done,
        };
        note::show(&self.agent, &note).await;
        Ok(())
    }

    /// Says this in the room. `None`: the agent was halted there, or follows it no more, before it
    /// was there.
    async fn says(
        &self,
        app: &App,
        seat: &Seat,
        news: &News,
        reply: &str,
        done: &[(String, RoomAction)],
        hops: u64,
    ) -> Option<Said> {
        let clean = self.org.scrub().done(reply);
        let mut shows = vec![&news.artifact_id];
        for (id, _) in done {
            if !shows.contains(&id) {
                shows.push(id);
            }
        }
        let message = json!({
            "body": clean.scrubbed,
            "from_agent": self.name(),
            "mentions": mentioned(&clean.scrubbed),
            "hop_count": hops + 1,
            "artifacts": shows,
        });
        let post = Post {
            org: &self.org,
            room_id: &seat.room_id,
            message,
        };
        // What a turn says about one change is one message, however often it is sent.
        let name = sha256_hex(format!("{} {}", self.of.id, news.named).as_bytes());
        let sent = post.answers(&name, || Self::is_still(app, &self.of.id));
        let entry = |kind: &str| self.entry_of(kind, news);
        let (entry, failed) = match sent.await? {
            Ok(_) if clean.redactions_count > 0 => {
                let taken = clean.redacted_categories.join(", ");
                (
                    entry("answered").detail(&format!("taken out: {taken}")),
                    None,
                )
            }
            Ok(_) => (entry("answered"), None),
            Err(why) => (entry("failed").detail(&why.to_string()), Some(why.message)),
        };
        self.notes(app, entry).await;
        Some(Said::InARoom {
            room: seat.room_name.clone(),
            reply: clean.scrubbed,
            failed,
        })
    }
}
