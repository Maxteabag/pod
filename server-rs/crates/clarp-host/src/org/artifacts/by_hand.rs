//! What somebody asks for about an artifact and an organization: to share it, to send it now, to
//! say which of two versions stands, to bring an earlier one back, and to share it no more.
//!
//! What cannot get through now is not refused. It is written down, said to be so, and done by
//! itself once the organization's server answers.

mod handed_on;

use clarp_kernel::artifacts::history::{Author, REVISION_CONFLICT, REVISION_NOT_FOUND};
use clarp_kernel::artifacts::shared::Linked;
use clarp_org::{Begun, LinkState as State, OrgLink};
use serde_json::{Map, Value, json};
use tokio::sync::OwnedMutexGuard;

pub(in crate::org) use handed_on::hands_on;

use super::routes::{for_whom, may_put_there};
use super::settle::{Asking, Now, Settled, Work, written};
use super::signed::by_agent;
use super::{Shared, no_such_artifact, outgoing, theirs, unshare};
use crate::bound_privacy::{Reader, local_script};
use crate::client_control::{controlled, nameless};
use crate::edge::App;
use crate::library::sides;
use crate::org::routes::{org_of, text};
use crate::org::server::OrgRefusal;
use crate::org::who::{Asker, Wants};

/// `POST /artifacts/<id>/share-to-org` `{org_id, auto_push, scope, scope_role, members,
/// source_room_id}`: shares an artifact with an organization. One that is shared there already is
/// brought up to date. What came to its owner by a link an agent hands on only where they wrote to
/// it in this turn, while that runs, and otherwise asks them on a card, as it does where it has an
/// app of theirs share it. A device that nobody knows yet to be theirs does not do here what an
/// agent does not do by itself either.
pub(crate) async fn share(
    app: &App,
    asker: &Asker,
    artifact_id: &str,
    asked: &Map<String, Value>,
) -> Result<Value, OrgRefusal> {
    let org_id = text(asked, "org_id");
    if org_id.is_empty() {
        let why = "Say which organization to share it with (org_id).";
        return Err(OrgRefusal::new(400, "org_id_required", why));
    }
    asker.may(app, Wants::Into(&org_id))?;
    let wish = Wish {
        auto_push: truth(asked, "auto_push")?,
        by_owner: asker.0 == Reader::Owner && !controlled(),
        readers: readers(asked)?,
        org_id,
    };
    let one = app.org.desk().one(artifact_id).lock_owned().await;
    let shared = Shared::find(app, artifact_id).ok_or_else(no_such_artifact)?;
    in_person_where_it_has_to_be(app, asker, &shared).await?;
    shared.may(app, asker, &wish.org_id)?;
    refuses(app, &shared, &wish.org_id, wish.by_owner)?;
    let is_handed_on = handed_on::is_so(&shared, &wish);
    if !is_handed_on {
        says_which_agent(app)?;
    }
    if asker.is_unconfirmed()
        && (is_handed_on || refuses(app, &shared, &wish.org_id, false).is_err())
    {
        asker.is_confirmed(app).await?;
    }
    let org = org_of(app, &wish.org_id)?;
    may_put_there(app, &org, asker.agent(app).as_deref(), &wish.readers.fields).await?;
    if !wish.by_owner && is_handed_on {
        let (agent, is_written_to) = asker.is_written_to(app).await?;
        if !is_written_to {
            drop(one);
            return handed_on::asks(app, &agent, &shared, &org, wish).await;
        }
    }
    let said = shared_by(app, &shared, wish, one).await?;
    if shared.artifact.from_outside.is_some() {
        handed_on::is_done(app, artifact_id).await;
    }
    Ok(said)
}

/// What only its owner in person has leave this computer ([`Shared::may`]) goes from no device that
/// they have still to say is theirs.
async fn in_person_where_it_has_to_be(
    app: &App,
    asker: &Asker,
    shared: &Shared,
) -> Result<(), OrgRefusal> {
    match shared.member.record.bound() {
        true => asker.is_confirmed(app).await,
        false => Ok(()),
    }
}

/// Where the app that an agent uses does not say which one that is, nobody can tell on which side of
/// the line it stands. While an organization's agents are here beside the owner's own, it has
/// nothing sent so that no card asks its owner for: its own command says whose turn it is.
fn says_which_agent(app: &App) -> Result<(), OrgRefusal> {
    if nameless().is_none() || local_script(app) {
        return Ok(());
    }
    let why = "An agent has an app do this, and the app does not say which one. Agents that work \
               for an organization are on this computer as well, so do it from your own turn: \
               pod-admin org artifact share, or pod-admin org artifact sync.";
    Err(OrgRefusal::new(403, "verified_turn_required", why))
}

/// What stands against it as things are, and is said before anybody is asked for it: it is none
/// that goes there, its owner is ending that it is shared, another organization has it, or others
/// had a part in it that only its owner hands on.
fn refuses(app: &App, shared: &Shared, wanted: &str, by_owner: bool) -> Result<(), OrgRefusal> {
    let artifact = &shared.artifact;
    outgoing::shareable(&artifact.as_shown().kind, artifact.from_outside.as_deref())?;
    let link = shared.link();
    if link.as_ref().is_some_and(OrgLink::is_ending) && !by_owner {
        let why = "Its owner is ending that this artifact is shared: only they share it again, in \
                   person.";
        return Err(OrgRefusal::new(403, "owner_only", why));
    }
    match link.filter(OrgLink::is_shared) {
        Some(link) if link.org_id == wanted => Ok(()),
        // Where it was shared with one this computer has left, nothing can be sent any more.
        Some(link) if app.org.knows(&link.org_id) => {
            let (org_id, id) = (&link.org_id, &artifact.artifact_id);
            let why = format!(
                "This artifact is shared with the organization {org_id} already. End that first: \
                 pod-admin org artifact unshare {id}."
            );
            let refused = OrgRefusal::new(409, "already_shared", why);
            Err(refused.with("org_id", org_id.as_str()))
        }
        _ if artifact.there.is_some() && !by_owner => {
            let why = "Others in an organization had a part in this artifact: only the owner in \
                       person shares it again.";
            Err(OrgRefusal::new(403, "owner_only", why))
        }
        _ => Ok(()),
    }
}

/// Shares it as somebody wants it, and answers how far that came.
async fn shared_by(
    app: &App,
    shared: &Shared,
    wish: Wish,
    one: OwnedMutexGuard<()>,
) -> Result<Value, OrgRefusal> {
    let work = shared.work(app);
    // What was not written down does not wait: it is refused, whatever it was that failed.
    let done = work.on_its_own(one, move |work| {
        let is_new = work.wished(&wish)?;
        let done = work.settle(Asking::ByHand);
        if let Err(why) = &done {
            if is_new {
                work.is_not_begun()?;
            }
            work.tells(why, wish.by_owner);
        }
        Ok(done)
    });
    answered(app, &shared.artifact.artifact_id, done.await?)
}

/// `POST /artifacts/<id>/org-sync` `{auto_push, push, over, theirs, stop, without_missing,
/// org_id}`: sends a shared artifact now, changes whether it is sent on its own, says whose version
/// stands where two do not go together, or ends that it is shared. One that is shared with another
/// than `org_id` is left as it is. Of one that nobody else can read any more the rest is done.
///
/// With `without_missing` its owner does without what of it cannot be had, which is for good. It is
/// a word of its own, so that no late choice between two versions is taken for it.
pub(crate) async fn change(
    app: &App,
    asker: &Asker,
    artifact_id: &str,
    asked: &Map<String, Value>,
) -> Result<Value, OrgRefusal> {
    let (auto_push, push) = (truth(asked, "auto_push")?, truth(asked, "push")?);
    let is = |key: &str| truth(asked, key).map(|given| given == Some(true));
    let (over, theirs, stop) = (is("over")?, is("theirs")?, is("stop")?);
    let without = is("without_missing")?;
    let invalid = |why| Err(OrgRefusal::new(400, "invalid_request", why));
    if usize::from(over) + usize::from(theirs) + usize::from(stop) > 1 {
        return invalid("Say one of over, theirs and stop.");
    }
    if without && !stop {
        return invalid("without_missing is said together with stop.");
    }
    if let Some(decided) = theirs::decide(app, asker, artifact_id, (over, theirs, stop)).await {
        return decided;
    }
    let one = app.org.desk().one(artifact_id).lock_owned().await;
    let shared = Shared::find(app, artifact_id).ok_or_else(no_such_artifact)?;
    let link = shared.link().ok_or_else(not_shared)?;
    // Once nobody else can read it there is nothing to be sent or chosen.
    let chooses = over || theirs || auto_push.is_some() || push == Some(false);
    if link.is_closed() && chooses {
        return Err(nobody_reads(artifact_id));
    }
    asker.may(app, Wants::Into(&link.org_id))?;
    let meant = text(asked, "org_id");
    if !meant.is_empty() && meant != link.org_id {
        let why = format!(
            "This artifact is shared with {}, and not with {meant}.",
            link.org_id
        );
        return Err(OrgRefusal::new(409, "not_shared", why));
    }
    let in_person = asker.0 == Reader::Owner;
    if stop || link.is_closed() {
        return unshare::asked(app, asker, &shared, &link, without, one).await;
    }
    in_person_where_it_has_to_be(app, asker, &shared).await?;
    shared.may(app, asker, &link.org_id)?;
    says_which_agent(app)?;
    let asking = match (over, theirs) {
        (true, _) => Asking::Mine,
        (_, true) => Asking::Theirs,
        _ => Asking::ByHand,
    };
    let push = push.unwrap_or(auto_push != Some(false) || asking != Asking::ByHand);
    let work = shared.work(app);
    let done = work.on_its_own(one, move |work| {
        if let Some(auto_push) = auto_push {
            work.relink(|now| {
                Some(OrgLink {
                    auto_push,
                    ..now.link.clone()
                })
            })?;
        }
        if push {
            let done = work.settle(asking);
            return done.inspect_err(|why| work.tells(why, in_person));
        }
        let link = work.now()?.map(|now| now.link);
        Ok(Settled::so_far(link, false))
    });
    answered(app, artifact_id, done.await)
}

/// Brings an earlier revision of a shared artifact back in the organization's record, so that the
/// two have one history. Answers whether that changed anything. `None`: it is not shared, or its
/// organization does not keep what it was: then its own history does it.
pub(crate) async fn restore(
    app: &App,
    by: &Author,
    artifact_id: &str,
    revision: u64,
    expected: Option<u64>,
) -> Result<Option<bool>, OrgRefusal> {
    let one = app.org.desk().one(artifact_id).lock_owned().await;
    let Some(shared) = Shared::find(app, artifact_id).filter(|shared| shared.link().is_some())
    else {
        return Ok(None);
    };
    let (work, by) = (shared.work(app), by.clone());
    let done = work.on_its_own(one, move |work| work.restore(&by, revision, expected));
    done.await
}

pub(super) fn not_shared() -> OrgRefusal {
    let why = "This artifact is shared with no organization: pod-admin org artifact share.";
    OrgRefusal::new(409, "not_shared", why)
}

/// To a choice about one that is shared no more, but for what is left of it there.
fn nobody_reads(artifact_id: &str) -> OrgRefusal {
    let why = format!(
        "Nobody else can read this artifact any more, so there is nothing to send or to choose. To \
         have the rest of its end done: pod-admin org artifact unshare {artifact_id}."
    );
    OrgRefusal::new(409, "not_shared", why)
}

/// What whoever asked is told. Where the server could not be asked, what is written down is told,
/// and it goes on by itself.
fn answered(
    app: &App,
    artifact_id: &str,
    done: Result<Settled, OrgRefusal>,
) -> Result<Value, OrgRefusal> {
    let why = match done {
        Ok(settled) => return Ok(said(artifact_id, &settled)),
        Err(why) if why.passing() => why,
        Err(why) => return Err(why),
    };
    let Some(link) = Shared::find(app, artifact_id).and_then(|shared| shared.link()) else {
        return Err(why);
    };
    app.org.desk().changed(artifact_id);
    let note = theirs::not_sent_yet(&link.org_id, &why);
    let mut said = said(artifact_id, &Settled::so_far(Some(link), false));
    said["note"] = json!(note);
    Ok(said)
}

pub(super) fn said(artifact_id: &str, settled: &Settled) -> Value {
    let link = settled.link.as_ref();
    let taken_out = link.map(|link| link.taken_out.clone()).unwrap_or_default();
    json!({
        "ok": true,
        "artifact_id": artifact_id,
        "org_sync": link.map_or(Value::Null, OrgLink::told),
        "sent": settled.sent,
        "taken_out": taken_out.row(),
    })
}

pub(super) fn truth(asked: &Map<String, Value>, key: &str) -> Result<Option<bool>, OrgRefusal> {
    match asked.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(truth)) => Ok(Some(*truth)),
        Some(_) => {
            let why = format!("{key} has to be true or false.");
            Err(OrgRefusal::new(400, "invalid_request", why))
        }
    }
}

/// Who somebody wants to read an artifact, as the organization's server is asked for it.
#[derive(Debug, Clone, Default, PartialEq)]
struct Readers {
    fields: Map<String, Value>,
    /// Somebody said so, and it is not only what goes without saying.
    said: bool,
}

/// What is asked for, and nothing where nobody is named ([`super::routes::for_whom`]).
fn readers(asked: &Map<String, Value>) -> Result<Readers, OrgRefusal> {
    let invalid = |why: &str| OrgRefusal::new(400, "invalid_request", why);
    let mut fields = Map::new();
    if let Some(members) = asked.get("members").filter(|members| !members.is_null()) {
        let one = |member: &Value| {
            let id = member["user_id"]
                .as_str()
                .filter(|id| !id.trim().is_empty())?;
            let role = member["role"].as_str().filter(|role| is_role(role))?;
            Some(json!({ "user_id": id.trim(), "role": role }))
        };
        let members = members
            .as_array()
            .and_then(|all| all.iter().map(one).collect());
        let members: Vec<Value> = members.ok_or_else(|| {
            invalid("members is a list of {user_id, role}, and a role is view or edit.")
        })?;
        if !members.is_empty() {
            fields.insert("members".to_owned(), json!(members));
        }
    }
    let role = text(asked, "scope_role");
    if !role.is_empty() {
        if !is_role(&role) {
            return Err(invalid("scope_role is view or edit."));
        }
        fields.insert("scope_role".to_owned(), json!(role));
    }
    let scope = text(asked, "scope");
    if !scope.is_empty() {
        fields.insert("scope".to_owned(), json!(scope));
    }
    let said = !fields.is_empty();
    let room = text(asked, "source_room_id");
    if !room.is_empty() {
        fields.insert("source_room_id".to_owned(), json!(room));
    }
    Ok(Readers { fields, said })
}

fn is_role(role: &str) -> bool {
    matches!(role, "view" | "edit")
}

/// How somebody wants an artifact shared.
struct Wish {
    org_id: String,
    auto_push: Option<bool>,
    /// The owner in person asks for it, and no agent.
    by_owner: bool,
    readers: Readers,
}

impl Wish {
    /// Whether they say who is to read something that is not there yet: what its owner wants
    /// shared goes to those the owner named, whatever an agent asks for.
    fn may_say(&self, link: &OrgLink) -> bool {
        self.by_owner || !link.by_owner
    }
}

impl Work {
    /// Writes down that it is to be shared as somebody wants it, and answers whether that is new.
    /// Whatever it is that refuses them here, nothing of their wish is kept.
    fn wished(&self, wish: &Wish) -> Result<bool, OrgRefusal> {
        // What is over but for the record there is over first, where there is a way there still.
        let closed = |now: &Now| now.link.is_closed() && self.knows(now);
        if self.now()?.is_some_and(|now| closed(&now)) {
            self.settle(Asking::Leaving).map_err(|why| {
                let message = format!(
                    "That this artifact was shared before is not wholly ended yet. {} Share it \
                     again once it is.{}",
                    why.message,
                    unshare::do_without(&self.artifact_id, &why)
                );
                OrgRefusal { message, ..why }
            })?;
        }
        match self.now()? {
            Some(now) if now.link.org_id == wish.org_id && now.link.is_shared() => {
                self.shared_on(&now, wish).map(|()| false)
            }
            _ => self.shared_anew(wish).map(|()| true),
        }
    }

    fn shared_anew(&self, wish: &Wish) -> Result<(), OrgRefusal> {
        let begun = Begun {
            since: self.clock(),
            asked: wish.readers.fields.clone(),
            sent: None,
            ends: false,
            refused: false,
        };
        let auto_push = wish.auto_push.unwrap_or(true);
        let link = OrgLink::begun(&wish.org_id, auto_push, wish.by_owner, begun);
        // What is not shared is marked by nobody who changes it: this is written whatever it says.
        let linked = Linked {
            link: Some(written(&link)?),
            ..Linked::default()
        };
        self.write(linked, Vec::new()).map(|_| ())
    }

    /// Who is to read it by this wish, with what goes without saying.
    fn asked_of(&self, wish: &Wish) -> Result<Map<String, Value>, OrgRefusal> {
        let org = org_of(&self.app, &wish.org_id)?;
        let mut asked = wish.readers.fields.clone();
        for_whom(&org.server(), &mut asked)?;
        Ok(asked)
    }

    /// It is shared there already, or was to be no more: then it is, as before.
    fn shared_on(&self, now: &Now, wish: &Wish) -> Result<(), OrgRefusal> {
        if wish.readers.said && self.is_for_others(now, wish)? {
            let org_id = &now.link.org_id;
            let why = format!(
                "This artifact is shared with {org_id} already. Who can read it is changed with: \
                 pod-admin org artifact sharing {}.",
                self.artifact_id
            );
            let refused = OrgRefusal::new(409, "already_shared", why);
            return Err(refused.with("org_id", org_id.as_str()));
        }
        self.relink(|now| {
            let mut link = OrgLink {
                auto_push: wish.auto_push.unwrap_or(now.link.auto_push),
                by_owner: now.link.by_owner || wish.by_owner,
                ..now.link.clone()
            };
            match &mut link.state {
                State::Beginning(begun) => {
                    (begun.ends, begun.refused) = (false, false);
                    if wish.readers.said && begun.sent.is_none() && wish.may_say(&now.link) {
                        begun.asked.clone_from(&wish.readers.fields);
                    }
                    // What the owner wants once more may be refused once more, and they are told.
                    if wish.by_owner {
                        (begun.since, link.told_of) = (self.clock(), None);
                    }
                }
                State::Stopping { .. } => {
                    let since = now.is_changed().then(|| now.author().to_string());
                    link.accepted(now.link.revision, since.as_deref(), self.clock());
                }
                _ => {}
            }
            Some(link)
        })
    }

    /// Whether others than these can read it there, or are to. Until something went out that can
    /// still be said anew, by whoever said it.
    fn is_for_others(&self, now: &Now, wish: &Wish) -> Result<bool, OrgRefusal> {
        match &now.link.state {
            State::Beginning(begun) if begun.sent.is_none() && wish.may_say(&now.link) => Ok(false),
            State::Beginning(begun) => {
                let org = org_of(&self.app, &wish.org_id)?;
                let mut decided = begun.asked.clone();
                for_whom(&org.server(), &mut decided)?;
                Ok(decided != self.asked_of(wish)?)
            }
            _ => {
                let there = self.there(&now.link.org_id)?;
                let scope = there.source(&now.link).current()?["scope"].clone();
                let asked = self.asked_of(wish)?;
                Ok(asked["scope"] != scope || asked.contains_key("members"))
            }
        }
    }

    fn restore(
        &self,
        by: &Author,
        revision: u64,
        expected: Option<u64>,
    ) -> Result<Option<bool>, OrgRefusal> {
        let Some(now) = self.now()? else {
            return Ok(None);
        };
        let at_first = matches!(
            now.link.state,
            State::Beginning(_) | State::Revoked | State::Stopping { .. }
        );
        if at_first {
            return Ok(None);
        }
        let there = self.there(&now.link.org_id)?;
        if !there.card.refs {
            return Ok(None);
        }
        let ground = sides::ground(&now.books.artifacts, &self.artifact_id, by);
        if ground.still_at(&self.artifact_id, expected).is_err() {
            return Err(self.changed_since(&now));
        }
        let row = now.row(revision).ok_or_else(|| {
            let why = format!("This artifact has no revision {revision}.");
            OrgRefusal::new(404, REVISION_NOT_FOUND, why)
        })?;
        let theirs = row.org.as_ref();
        let theirs = theirs.filter(|org| org.artifact_id == now.link.org_artifact_id);
        let Some(theirs) = theirs.map(|org| org.revision) else {
            let why = format!(
                "Revision {revision} is only on this computer: {} never had it, and it is not \
                 sent there. Publish what it says as a new version, or end the sharing first.",
                now.link.org_id
            );
            return Err(OrgRefusal::new(409, "revision_local_only", why));
        };
        // What waits here is a revision too before another takes its place.
        let apart = matches!(now.link.state, State::Conflict(..));
        self.settle(if apart {
            Asking::Theirs
        } else {
            Asking::ByHand
        })?;
        let Some(after) = self.now()?.filter(|after| after.link.state == State::Live) else {
            return Ok(None);
        };
        // Whoever asks for it has read something else than what is there now.
        let same = after.shown.says_itself() == now.shown.says_itself();
        if expected.is_some() && !apart && !same {
            return Err(self.changed_since(&after));
        }
        let mut asked = Map::new();
        asked.insert("revision".to_owned(), json!(theirs));
        asked.insert("expected_revision".to_owned(), json!(after.link.revision));
        asked.extend(by_agent(self.name_there(&after.link.org_id, by)));
        let path = format!("/v1/artifacts/{}", after.link.org_artifact_id);
        match there.server.restore(&path, &Value::Object(asked)) {
            Ok(made) => {
                let revision = made["revision"].as_u64();
                let changed = revision != Some(after.link.revision);
                self.made.replace(revision.map(|it| (it, by.clone())));
                // Whatever becomes of the next question, it is told here in the end.
                self.app.org.desk().hears(&self.artifact_id, super::ANY);
                if changed {
                    self.settle(Asking::Itself)?;
                }
                Ok(Some(changed))
            }
            Err(why) if why.code == REVISION_CONFLICT => {
                self.settle(Asking::Itself)?;
                Err(self.now()?.map_or(why, |now| self.changed_since(&now)))
            }
            Err(why) => Err(why),
        }
    }

    fn changed_since(&self, now: &Now) -> OrgRefusal {
        let why = format!(
            "This artifact was changed since: it is at revision {} now. Look at it again.",
            now.number
        );
        OrgRefusal::new(409, REVISION_CONFLICT, why).with("current_revision", now.number)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn read(asked: Value) -> Result<(Value, bool), String> {
        let read = readers(asked.as_object().unwrap());
        read.map(|read| (Value::Object(read.fields), read.said))
            .map_err(|why| why.code)
    }

    #[test]
    fn who_is_to_read_it_is_what_somebody_said() {
        assert_eq!(read(json!({})), Ok((json!({}), false)));
        assert_eq!(
            read(json!({ "source_room_id": "r1" })),
            Ok((json!({ "source_room_id": "r1" }), false))
        );
        let bob = json!([{ "user_id": "usr-bob", "role": "edit" }]);
        assert_eq!(
            read(json!({ "members": bob })),
            Ok((json!({ "members": bob }), true))
        );
        assert_eq!(
            read(json!({ "scope": "group:ops", "scope_role": "view", "source_room_id": "r1" })),
            Ok((
                json!({ "scope": "group:ops", "scope_role": "view", "source_room_id": "r1" }),
                true
            ))
        );
    }

    #[test]
    fn a_role_nobody_knows_is_refused() {
        for asked in [
            json!({ "scope_role": "owner" }),
            json!({ "members": [{ "user_id": "usr-bob", "role": "owner" }] }),
            json!({ "members": [{ "user_id": "", "role": "view" }] }),
            json!({ "members": [{ "role": "view" }] }),
            json!({ "members": "usr-bob" }),
        ] {
            assert_eq!(
                read(asked.clone()),
                Err("invalid_request".to_owned()),
                "{asked}"
            );
        }
    }
}
