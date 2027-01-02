//! Who can read an artifact at an organization, as its server keeps it.
//!
//! All of it is written at once, on top of what was read: two who change it at the same time
//! never undo each other without knowing. The owner in person does it, and an agent that they told
//! to. Otherwise an agent asks them.

use std::collections::BTreeMap;

use clarp_kernel::artifacts::history::InOrg;
use clarp_org::OrgLink;
use serde_json::{Map, Value, json};

use super::cards::{self, About};
use super::meant::Meant;
use super::settle::Work;
use super::{ANY, Shared, incoming};
use crate::bound_privacy::{Change, Reader, asked_no_more};
use crate::edge::App;
use crate::org::ask::SAY_SO;
use crate::org::routes::{beside, org_of};
use crate::org::says::{People, Person, alike};
use crate::org::server::{OrgRefusal, Server};
use crate::org::who::{Asker, Wants};

/// What a scope is that somebody names.
pub(super) const SCOPES: &str = "scope is private, org or group:<slug>.";

fn at(org_artifact_id: &str) -> String {
    format!("/v1/artifacts/{org_artifact_id}/sharing")
}

/// `GET …/sharing`: who can read it, and what each of them may do.
pub(super) async fn read(
    app: &App,
    asker: &Asker,
    org_id: &str,
    id: &str,
) -> Result<Value, OrgRefusal> {
    asker.may(app, Wants::Into(org_id))?;
    let meant = Meant::of(app, org_id, id)?;
    let inside = meant.is_for(app, asker).await?;
    let (server, path) = (meant.org.server(), at(&meant.id));
    let mut sharing = beside(move || server.get(&path)).await?;
    if !inside {
        without_names(&mut sharing);
    }
    Ok(sharing)
}

/// What people there are called is theirs to say, and is read by those who work for it.
fn without_names(sharing: &mut Value) {
    for member in sharing["members"].as_array_mut().into_iter().flatten() {
        if let Some(fields) = member.as_object_mut() {
            fields.retain(|name, _| matches!(name.as_str(), "user_id" | "role"));
        }
    }
}

/// `PUT …/sharing` `{scope, scope_role, members, with, without, expected_sharing_revision}`: who
/// can read it from now on. What is not named stays as it is.
pub(super) async fn change(
    app: &App,
    asker: &Asker,
    org_id: &str,
    id: &str,
    asked: &Map<String, Value>,
) -> Result<Value, OrgRefusal> {
    asker.may(app, Wants::Into(org_id))?;
    let meant = Meant::of(app, org_id, id)?;
    let inside = meant.is_for(app, asker).await?;
    if let Some(shared) = &meant.here {
        shared.may(asker, org_id)?;
    }
    let (server, path) = (meant.org.server(), at(&meant.id));
    let now = beside(move || server.get(&path)).await?;
    let mut shown = now.clone();
    if !inside {
        without_names(&mut shown);
    }
    let next = next(&shown, asked)?;
    if same(&now, &next) {
        return Ok(json!({ "ok": true, "changed": false, "sharing": shown }));
    }
    asker.is_confirmed(app).await?;
    let in_person = asker.0 == Reader::Owner && !crate::client_control::controlled();
    let is_told =
        !in_person && !crate::client_control::controlled() && asker.is_told_to(app).await?;
    let at_once =
        in_person || (is_told && (!gives_more(&now, &next) || meant.is_an_agents_to_share().await));
    if at_once {
        let mut made = written(app, org_id, &meant.id, next).await?;
        asked_no_more(app, |asked| {
            matches!(asked, Change::Sharing { org_id: org, artifact_id, sharing, .. }
                if org == org_id && *artifact_id == meant.id && same(&made, sharing))
        })
        .await;
        if in_person {
            return Ok(json!({ "ok": true, "changed": true, "sharing": made }));
        }
        if !inside {
            without_names(&mut made);
        }
        return Ok(json!({ "ok": true, "changed": true, "sharing": made, "note": SAY_SO }));
    }
    let title = meant.title().await?;
    let (server, people) = (meant.org.server(), people(&now, &next));
    let people = beside(move || known(&server, people)).await?;
    let about = About {
        org_id,
        org_artifact_id: &meant.id,
        title: &title,
        here: meant.here.as_ref(),
    };
    cards::ask_sharing_of(
        app,
        &asker.for_artifact_change(app),
        &about,
        &now,
        &next,
        &people,
    )
    .await
}

/// Has the organization's server write it, and tells the link of the artifact here, where there is
/// one.
pub(super) async fn written(
    app: &App,
    org_id: &str,
    org_artifact_id: &str,
    sharing: Value,
) -> Result<Value, OrgRefusal> {
    let server = org_of(app, org_id)?.server();
    let path = at(org_artifact_id);
    let made = beside(move || {
        let made = server.put(&path, &sharing)?;
        // One that answers with something else is asked how it stands.
        if made["sharing_revision"].is_u64() {
            Ok(made)
        } else {
            server.get(&path)
        }
    })
    .await?;
    let here = Shared::of_org(app, org_id, org_artifact_id);
    if let (Some(shared), Some(revision)) = (here, made["sharing_revision"].as_u64()) {
        let id = shared.artifact.artifact_id.clone();
        let one = app.org.desk().one(&id).lock_owned().await;
        let told = shared
            .work(app)
            .on_its_own(one, move |work| work.shared_as(revision));
        if told.await.is_err() {
            app.org.desk().hears(&id, ANY);
        }
    }
    Ok(made)
}

impl Work {
    fn shared_as(&self, sharing_revision: u64) -> Result<(), OrgRefusal> {
        self.relink(|now| {
            Some(OrgLink {
                sharing_revision,
                ..now.link.clone()
            })
        })
    }
}

fn invalid(why: impl Into<String>) -> OrgRefusal {
    OrgRefusal::new(400, "invalid_request", why)
}

/// Somebody and what they may do, as an address or a body names them.
fn member(one: &Value) -> Result<(String, String), OrgRefusal> {
    let user_id = one["user_id"].as_str().unwrap_or_default().trim();
    let role = one["role"].as_str().unwrap_or("view");
    if user_id.is_empty() || !matches!(role, "view" | "edit") {
        return Err(invalid(
            "Name people as {user_id, role}, and a role is view or edit.",
        ));
    }
    Ok((user_id.to_owned(), role.to_owned()))
}

fn listed<'a>(
    asked: &'a Map<String, Value>,
    name: &str,
) -> Result<Option<&'a Vec<Value>>, OrgRefusal> {
    match asked.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(all)) => Ok(Some(all)),
        Some(_) => Err(invalid(format!("{name} has to be a list."))),
    }
}

/// Whether this is for those who are named, for a group or for everybody there, and for no chat.
pub(super) fn is_for_some(scope: &str) -> bool {
    let group = scope.strip_prefix("group:");
    matches!(scope, "private" | "org") || group.is_some_and(|group| !group.is_empty())
}

/// All of what is to be written, of how it is `now` and what is asked for.
fn next(now: &Value, asked: &Map<String, Value>) -> Result<Value, OrgRefusal> {
    let scope = now["scope"].as_str().unwrap_or_default();
    if scope.starts_with("room:") {
        let why = "This belongs to a chat: the people in it can read it, and nobody else.";
        return Err(OrgRefusal::new(400, "dm_scope_fixed", why));
    }
    if now["can_manage"] == false {
        let why = "Only whoever owns this artifact there changes who can read it.";
        return Err(OrgRefusal::new(403, "not_artifact_owner", why));
    }
    let revision = &now["sharing_revision"];
    let expected = asked
        .get("expected_sharing_revision")
        .filter(|given| !given.is_null());
    if expected.is_some_and(|expected| expected != revision) {
        let why = "Who can read this artifact was changed since. Look at it again.";
        let fields = now.as_object().into_iter().flatten();
        let refused = OrgRefusal::new(409, "sharing_conflict", why);
        // How it stands now is told as its server tells it: beside the code.
        return Err(fields.fold(refused, |why, (name, value)| why.with(name, value.clone())));
    }
    let word = |name: &str| match asked.get(name) {
        None | Some(Value::Null) => Ok(now[name].clone()),
        Some(Value::String(word)) if !word.trim().is_empty() => Ok(json!(word.trim())),
        Some(_) => Err(invalid(format!("{name} has to be a word."))),
    };
    let (scope, scope_role) = (word("scope")?, word("scope_role")?);
    if !scope.as_str().is_some_and(is_for_some) {
        return Err(invalid(SCOPES));
    }
    if !matches!(scope_role.as_str(), Some("view" | "edit")) {
        return Err(invalid("scope_role is view or edit."));
    }
    let all = listed(asked, "members")?.or(now["members"].as_array());
    let owner = now["owner_user_id"].as_str();
    let mut members: Vec<(String, String)> = Vec::new();
    for one in all
        .into_iter()
        .flatten()
        .filter(|one| one["user_id"].as_str() != owner)
    {
        members.push(member(one)?);
    }
    for one in listed(asked, "with")?.into_iter().flatten() {
        let (user_id, role) = member(one)?;
        members.retain(|(known, _)| *known != user_id);
        members.push((user_id, role));
    }
    for one in listed(asked, "without")?.into_iter().flatten() {
        let user_id = one.as_str().unwrap_or_default().trim();
        if !members.iter().any(|(known, _)| known == user_id) {
            let why = format!("{user_id} is not named among those who can read it.");
            return Err(OrgRefusal::new(400, "unknown_member", why));
        }
        members.retain(|(known, _)| known != user_id);
    }
    let members: Vec<Value> = members
        .into_iter()
        .map(|(user_id, role)| json!({ "user_id": user_id, "role": role }))
        .collect();
    Ok(json!({
        "scope": scope,
        "scope_role": scope_role,
        "members": members,
        "expected_sharing_revision": revision,
    }))
}

/// The people in it, but for its owner.
fn named(sharing: &Value) -> BTreeMap<String, String> {
    let all = sharing["members"].as_array().into_iter().flatten();
    all.filter(|one| one["user_id"] != sharing["owner_user_id"])
        .filter_map(|one| member(one).ok())
        .collect()
}

/// Whether the two let the same people do the same.
fn same(now: &Value, next: &Value) -> bool {
    ["scope", "scope_role"]
        .iter()
        .all(|name| now[*name] == next[*name])
        && named(now) == named(next)
}

/// Whether somebody can do more with it by `next` than by `now`. Who is in a group is not known
/// here: one is somebody new, unless everybody there could read it before.
fn gives_more(now: &Value, next: &Value) -> bool {
    let (before, then) = (named(now), named(next));
    let of = |sharing: &Value, name: &str| {
        let word = sharing[name].as_str().unwrap_or_default();
        word.to_owned()
    };
    let lets_change = |role: &str| role == "edit";
    let more = |was: &str, is: &str| lets_change(is) && !lets_change(was);
    let by_name = then
        .iter()
        .any(|(user_id, role)| before.get(user_id).is_none_or(|was| more(was, role)));
    let (was, is) = (of(now, "scope"), of(next, "scope"));
    let is_new = is != was && was != "org";
    let by_scope =
        is != "private" && (is_new || more(&of(now, "scope_role"), &of(next, "scope_role")));
    by_name || by_scope
}

impl Shared {
    /// Whether others had a part in what is shown of it here, or in any version of it there, as far
    /// as this computer knows.
    fn others_had_a_part(&self, org_artifact_id: &str) -> bool {
        let view = self.member.agent.view();
        let mut rows = view.books.artifacts.rows(&self.artifact.artifact_id).iter();
        let is_there = |org: &InOrg| org.artifact_id == org_artifact_id;
        self.artifact.there.is_some()
            || rows.any(|row| row.others && row.org.as_ref().is_some_and(is_there))
    }
}

impl Meant {
    /// Whether an agent would share this for the first time without asking: then it lets one more
    /// read it in the same way. It is on this computer, its owner is not ending that it is shared,
    /// and it is known that nobody else had a part in any version of it there. What others wrote
    /// only the owner in person hands on, and whoever is let in reads every version.
    async fn is_an_agents_to_share(&self) -> bool {
        let Some(shared) = &self.here else {
            return false;
        };
        let ends = shared.link().is_some_and(|link| link.is_ending());
        if ends || shared.others_had_a_part(&self.id) {
            return false;
        }
        // This computer may not have heard yet of what others wrote just now.
        let (org, id, me) = (self.org.clone(), self.id.clone(), self.org.joined().user_id);
        let made = beside(move || incoming::pages(&org.server(), &id, usize::MAX)).await;
        made.is_ok_and(|(made, all)| {
            let by_me = |made: &Value| made["updated_by"] == me.as_str();
            all && !made.is_empty() && made.values().all(by_me)
        })
    }
}

/// A text of the server's that says something.
fn said(of: &Value, name: &str) -> Option<String> {
    let said = of[name].as_str().filter(|said| !said.trim().is_empty());
    said.map(str::to_owned)
}

/// Everybody named in either, with what they are called where that is known already.
pub(super) fn people(now: &Value, next: &Value) -> People {
    let all = named(now).into_keys().chain(named(next).into_keys());
    let mut people: People = all.map(|user_id| (user_id, Person::default())).collect();
    for one in now["members"].as_array().into_iter().flatten() {
        if let Some(person) = one["user_id"].as_str().and_then(|id| people.get_mut(id)) {
            person.name = said(one, "display_name");
        }
    }
    people
}

/// Asks who those are, so that the owner knows whom a yes lets in: the address of each, and what
/// those are called that are not known yet. Somebody who is not there cannot be let in.
pub(super) fn known(server: &Server, mut people: People) -> Result<People, OrgRefusal> {
    if people.is_empty() {
        return Ok(people);
    }
    // A server that does not tell this member of everybody tells no address.
    let listed = match server.get("/v1/users") {
        Err(why) if matches!(why.status, 403 | 404) => Value::Null,
        listed => listed?,
    };
    let everybody: Vec<&Value> = listed["users"].as_array().into_iter().flatten().collect();
    for one in &everybody {
        if let Some(person) = one["id"].as_str().and_then(|id| people.get_mut(id)) {
            person.address = said(one, "email");
            person.name = person.name.take().or_else(|| said(one, "display_name"));
        }
    }
    for (user_id, person) in people.iter_mut().filter(|(_, one)| one.name.is_none()) {
        match server.member(user_id) {
            Ok(found) => person.name = said(&found, "display_name"),
            Err(why) if why.code == "member_not_found" => {
                let why = format!("There is nobody called {user_id} in this organization.");
                return Err(OrgRefusal::new(400, "unknown_member", why));
            }
            // A server that does not tell of its members says so when it is asked to let one in.
            Err(why) if why.status == 404 || why.status == 403 => {}
            Err(why) => return Err(why),
        }
    }
    for (user_id, person) in &mut people {
        let called = person.name.as_deref().map(alike);
        let mut others = everybody.iter().filter(|one| one["id"] != **user_id);
        person.namesake = others.any(|one| {
            let other = said(one, "display_name").map(|name| alike(&name));
            other.is_some() && other == called
        });
    }
    Ok(people)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn now() -> Value {
        json!({
            "scope": "org", "scope_role": "view", "owner_user_id": "usr-alice",
            "members": [
                { "user_id": "usr-alice", "role": "owner", "display_name": "alice" },
                { "user_id": "usr-bob", "role": "edit", "display_name": "bob" },
            ],
            "sharing_revision": 4, "can_manage": true, "my_role": "owner",
        })
    }

    fn asked(asked: Value) -> Result<Value, String> {
        next(&now(), asked.as_object().unwrap()).map_err(|why| why.code)
    }

    #[test]
    fn what_is_not_named_stays_as_it_is() {
        let whole = |scope: &str, members: Value| {
            json!({
                "scope": scope, "scope_role": "view", "members": members,
                "expected_sharing_revision": 4,
            })
        };
        let bob = json!({ "user_id": "usr-bob", "role": "edit" });
        assert_eq!(asked(json!({})), Ok(whole("org", json!([bob]))));
        assert!(same(&now(), &asked(json!({})).unwrap()));
        let carol = json!({ "user_id": "usr-carol", "role": "view" });
        assert_eq!(
            asked(json!({ "scope": "private", "with": [{ "user_id": "usr-carol" }] })),
            Ok(whole("private", json!([bob, carol])))
        );
        assert_eq!(
            asked(json!({ "without": ["usr-bob"] })),
            Ok(whole("org", json!([])))
        );
        let views = json!([{ "user_id": "usr-bob", "role": "view" }]);
        assert_eq!(
            asked(json!({ "with": views })),
            Ok(whole("org", views.clone()))
        );
        assert_eq!(asked(json!({ "members": [] })), Ok(whole("org", json!([]))));
    }

    /// Whoever can read it then and could not before, or may change it and might not.
    #[test]
    fn somebody_new_and_somebody_with_more_to_do_are_told_from_everything_else() {
        let of = |scope: &str, role: &str, members: &[(&str, &str)]| {
            let member =
                |(user_id, role): &(&str, &str)| json!({ "user_id": user_id, "role": role });
            let members: Vec<Value> = members.iter().map(member).collect();
            json!({ "scope": scope, "scope_role": role, "members": members })
        };
        let (bob, edits) = (("usr-bob", "view"), ("usr-bob", "edit"));
        let carol = ("usr-carol", "view");
        for (now, next, more) in [
            (of("org", "view", &[bob]), of("org", "view", &[]), false),
            (
                of("org", "edit", &[edits]),
                of("org", "view", &[bob]),
                false,
            ),
            (of("org", "view", &[]), of("group:ops", "view", &[]), false),
            (
                of("group:ops", "edit", &[bob]),
                of("private", "edit", &[bob]),
                false,
            ),
            (
                of("private", "view", &[bob]),
                of("private", "edit", &[bob]),
                false,
            ),
            (
                of("private", "view", &[bob]),
                of("private", "view", &[bob, carol]),
                true,
            ),
            (
                of("private", "view", &[bob]),
                of("private", "view", &[carol]),
                true,
            ),
            (
                of("private", "view", &[bob]),
                of("private", "view", &[edits]),
                true,
            ),
            (
                of("private", "view", &[]),
                of("group:ops", "view", &[]),
                true,
            ),
            (
                of("group:ops", "view", &[]),
                of("group:sales", "view", &[]),
                true,
            ),
            (of("group:ops", "view", &[]), of("org", "view", &[]), true),
            (of("org", "view", &[]), of("org", "edit", &[]), true),
            (of("org", "view", &[]), of("group:ops", "edit", &[]), true),
            // Whether somebody who is named could read it as one of everybody is not known here.
            (of("org", "view", &[]), of("private", "view", &[bob]), true),
        ] {
            assert_eq!(gives_more(&now, &next), more, "{now} -> {next}");
        }
    }

    #[test]
    fn what_cannot_be_is_refused_before_anybody_is_asked() {
        for (wrong, code) in [
            (json!({ "scope": "room:r1" }), "invalid_request"),
            (json!({ "scope": "group:" }), "invalid_request"),
            (json!({ "scope_role": "owner" }), "invalid_request"),
            (
                json!({ "with": [{ "user_id": "usr-carol", "role": "owner" }] }),
                "invalid_request",
            ),
            (json!({ "with": "usr-carol" }), "invalid_request"),
            (json!({ "without": ["usr-carol"] }), "unknown_member"),
            (
                json!({ "scope": "private", "expected_sharing_revision": 3 }),
                "sharing_conflict",
            ),
        ] {
            assert_eq!(asked(wrong.clone()), Err(code.to_owned()), "{wrong}");
        }
        // How it stands is told beside the code, as its server tells it.
        let late = json!({ "scope": "private", "expected_sharing_revision": 3 });
        let refused = next(&now(), late.as_object().unwrap()).unwrap_err().body();
        assert_eq!(
            (&refused["sharing_revision"], &refused["scope"]),
            (&json!(4), &json!("org"))
        );
        assert_eq!(refused["members"], now()["members"]);
        assert_eq!(refused["error"], "sharing_conflict");
        let mut rooms = now();
        rooms["scope"] = json!("room:r1");
        let refused = next(&rooms, &Map::new()).unwrap_err();
        assert_eq!(refused.code, "dm_scope_fixed");
        let mut others = now();
        others["can_manage"] = json!(false);
        assert_eq!(
            next(&others, &Map::new()).unwrap_err().code,
            "not_artifact_owner"
        );
    }
}
