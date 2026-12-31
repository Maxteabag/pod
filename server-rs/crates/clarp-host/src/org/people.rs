//! The people of an organization, as the others there are told of them, and what the owner of this
//! computer is called there, says of themselves and is seen with.
//!
//! An agent that works for the organization looks somebody up to write to them, or to share
//! something with them: both take the id they have there. What anybody is called and says of
//! themselves are words of their own.
//!
//! The owner's are for the owner to choose. From here they change them at once, and an agent asks
//! them on a card. Either is written with the owner's own sign-in, which this computer has where
//! the organization was joined with an invitation or as a member, and not where it signs in as a
//! Host alone.

use std::fmt::Write as _;
use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::routing::get;
use axum::{Json, Router};
use clarp_kernel::artifacts::decisions::Ask;
use clarp_org::{Scrub, TakenOut, chosen_bio, chosen_name, plain_name, quoted};
use serde_json::{Map, Value, json};

use super::ask::{self, WAITS};
use super::members::{Membership, no_member_sign_in};
use super::routes::{beside, by_others, fields, only, org_of};
use super::server::OrgRefusal;
use super::who::{Asker, Wants};
use crate::bound_privacy::{Avatar, Change, Reader};
use crate::edge::{ApiError, App};

pub(crate) mod picture;

use picture::Picture;

/// What is told of somebody. How to reach them outside of the organization is not.
const TOLD: [&str; 7] = [
    "user_id",
    "kind",
    "display_name",
    "bio",
    "role",
    "status",
    "groups",
];

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/orgs/{org_id}/members", get(members))
        .route("/orgs/{org_id}/members/{user_id}", get(member))
        .route("/orgs/{org_id}/profile", get(profile).patch(change))
}

fn told(person: &Value) -> Value {
    let named = TOLD
        .iter()
        .filter_map(|name| Some(((*name).to_owned(), person.get(*name)?.clone())));
    Value::Object(named.collect())
}

/// Refuses what a server does not do that is from before anybody could be looked up. Blocks.
fn has_people(org: &Membership) -> Result<(), OrgRefusal> {
    if org.card()?.people {
        Ok(())
    } else {
        Err(OrgRefusal::outdated())
    }
}

// ---- who is there --------------------------------------------------------------------------------

/// `GET /orgs/{org_id}/members?q=&after=&limit=`: the people there, those whose name holds `q`
/// where it is given. `next_after` goes on from the last one, where there are more.
async fn members(
    State(app): State<App>,
    Path(org_id): Path<String>,
    RawQuery(query): RawQuery,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    let org = org_of(&app, &org_id)?;
    let asked = only(query.as_deref(), &["q", "after", "limit"]);
    let listed = beside(move || {
        has_people(&org)?;
        org.server().get(&format!("/v1/members?{asked}"))
    });
    let listed = listed.await?;
    let people = listed["members"].as_array().into_iter().flatten().map(told);
    let said = json!({
        "org_id": org_id,
        "members": people.collect::<Vec<_>>(),
        "next_after": listed["next_after"],
    });
    Ok(Json(by_others(&asker, said)))
}

/// `GET /orgs/{org_id}/members/{user_id}`: somebody there.
async fn member(
    State(app): State<App>,
    Path((org_id, user_id)): Path<(String, String)>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Out(&org_id))?;
    let org = org_of(&app, &org_id)?;
    let found = beside(move || {
        has_people(&org)?;
        org.server().member(&user_id)
    });
    let said = json!({ "org_id": org_id, "member": told(&found.await?) });
    Ok(Json(by_others(&asker, said)))
}

// ---- the owner themselves ------------------------------------------------------------------------

/// The owner's own profile. An app shows the picture itself, where they look at it there.
fn own(me: &Value) -> Value {
    let mut profile = told(me);
    profile["has_avatar"] = json!(Picture::is_there(me));
    profile
}

/// What the owner is to be called, and to say of themselves. What is not named stays.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Words {
    pub display_name: Option<String>,
    pub bio: Option<String>,
}

impl Words {
    /// Reads what somebody asks for, with what may not leave this computer taken out of it.
    fn read(asked: &Map<String, Value>, scrub: Scrub) -> Result<(Self, TakenOut), OrgRefusal> {
        let (mut words, mut taken_out) = (Self::default(), TakenOut::default());
        let said = asked
            .iter()
            .filter(|(key, value)| !value.is_null() && !picture::FIELDS.contains(&key.as_str()));
        for (key, value) in said {
            let wrong = |why: &str| OrgRefusal::new(400, "invalid_request", format!("{key} {why}"));
            let given = value.as_str().ok_or_else(|| wrong("is a text."))?;
            match key.as_str() {
                "display_name" => words.display_name = Some(name(given, scrub)?),
                "bio" => {
                    let bio = taken_out.note(scrub.done(given));
                    let bio = chosen_bio(&bio).ok_or_else(|| {
                        let why = "What you say of yourself has at most 280 characters, and none \
                                   that cannot be seen.";
                        OrgRefusal::new(400, "invalid_bio", why)
                    });
                    words.bio = Some(bio?);
                }
                _ => {
                    return Err(wrong(
                        "is not changed from here: display_name, bio, avatar_base64 and \
                         remove_avatar are.",
                    ));
                }
            }
        }
        Ok((words, taken_out))
    }

    /// What of it differs from how the owner is shown there now.
    fn over(self, now: &Value) -> Self {
        let new = |words: Option<String>, key: &str| {
            words.filter(|words| now[key].as_str().unwrap_or_default() != words)
        };
        Self {
            display_name: new(self.display_name, "display_name"),
            bio: new(self.bio, "bio"),
        }
    }

    fn fields(self) -> Value {
        let mut fields = Map::new();
        for (key, words) in [("display_name", self.display_name), ("bio", self.bio)] {
            fields.extend(words.map(|words| (key.to_owned(), json!(words))));
        }
        Value::Object(fields)
    }
}

/// Everybody there would read what stands for something that was taken out of a name.
fn name(given: &str, scrub: Scrub) -> Result<String, OrgRefusal> {
    let wrong = |why: &str| OrgRefusal::new(400, "invalid_display_name", why);
    if scrub.done(given).redactions_count > 0 {
        return Err(wrong(
            "A key, an address or a phone number is no name to be known by there.",
        ));
    }
    chosen_name(given).ok_or_else(|| {
        wrong("A name has 1 to 80 characters in one line, all of which can be seen.")
    })
}

/// `GET /orgs/{org_id}/profile`: what the owner is called there and says of themselves, whether
/// the others see a picture of them, and whether that can be changed from this computer.
async fn profile(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    let org = org_of(&app, &org_id)?;
    let can_change = org.joined().device.is_some();
    let me = beside(move || org.server().get("/v1/me")).await?;
    Ok(Json(
        json!({ "org_id": org_id, "profile": own(&me), "can_change": can_change }),
    ))
}

/// `PATCH /orgs/{org_id}/profile` `{display_name, bio, avatar_base64 | remove_avatar}`: what the
/// owner is called there from now on, says of themselves and is seen with. An agent asks the owner
/// for it.
async fn change(
    State(app): State<App>,
    Path(org_id): Path<String>,
    asker: Asker,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    asker.may(&app, Wants::Into(&org_id))?;
    let org = org_of(&app, &org_id)?;
    let in_person = asker.0 == Reader::Owner;
    let scrub = match in_person && org.keeps_contact_details() {
        true => Scrub::AllButContactDetails,
        false => Scrub::Everything,
    };
    let asked = fields(&body)?;
    let (words, taken_out) = Words::read(&asked, scrub)?;
    let picture = beside(move || Picture::read(&asked)).await?;
    if words == Words::default() && picture.is_none() {
        let why = "Say what to change: display_name, bio, avatar_base64 or remove_avatar.";
        return Err(OrgRefusal::new(400, "empty_update", why).into());
    }
    let of = org.clone();
    let now = beside(move || {
        has_people(&of)?;
        // Nobody is asked for what cannot be done then.
        of.joined().device.ok_or_else(no_member_sign_in)?;
        of.server().get("/v1/me")
    });
    let now = now.await?;
    let words = words.over(&now);
    let picture = picture.filter(|next| *next != Picture::Gone || Picture::is_there(&now));
    let mut said = json!({
        "ok": true,
        "org_id": org_id,
        "changed": false,
        "profile": own(&now),
        "taken_out": taken_out.row(),
    });
    if words == Words::default() && picture.is_none() {
        return Ok(Json(said));
    }
    let unread = || OrgRefusal::unreadable(&org.joined().url);
    let revision = now["profile_revision"].as_u64().ok_or_else(unread)?;
    if in_person {
        let next = written(&app, &org_id, (words, picture), revision).await?;
        // Its server knows a picture that it shows already.
        said["changed"] = json!(next["profile_revision"] != now["profile_revision"]);
        said["profile"] = own(&next);
        return Ok(Json(said));
    }
    let agent = asker.agent(&app);
    let agent =
        agent.ok_or_else(|| OrgRefusal::new(403, "owner_only", "Only the owner does this."))?;
    said["note"] = json!(WAITS);
    let avatar = match picture {
        None => None,
        Some(Picture::Gone) => Some(Avatar::Removed),
        Some(Picture::New(jpeg)) => {
            let file = picture::kept(&app, &agent, jpeg).await?;
            let shows = file.public();
            said["picture"] = json!({ "asset_id": file.asset_id, "markdown": shows["markdown"] });
            said["note"] = json!(format!("{WAITS} {SHOW_IT}"));
            Some(Avatar::File {
                asset_id: file.asset_id,
                sha256: file.sha256,
            })
        }
    };
    let card = card(
        &ask::asks(&app, &asker),
        &org_id,
        &now,
        (&words, avatar.as_ref()),
    );
    let change = Change::Profile {
        org_id,
        display_name: words.display_name,
        bio: words.bio,
        avatar,
        revision,
    };
    said["asked"] = ask::asked(&app, &asker, &agent.record, change, card).await?;
    Ok(Json(said))
}

/// What the asking agent is told beside that where it asks for a picture.
const SHOW_IT: &str = "Not every app draws the picture on the card, and your owner has to see it \
                       to say yes to it: put the markdown of `picture` into your answer as it is.";

/// What the owner is asked: what everybody there sees of them now, and what they would see.
fn card(
    persona: &str,
    org_id: &str,
    now: &Value,
    (next, avatar): (&Words, Option<&Avatar>),
) -> Ask {
    let mut beside = String::new();
    let text = |key: &str| now[key].as_str().unwrap_or_default();
    if let Some(name) = &next.display_name {
        let _ = writeln!(
            beside,
            "Your name there now: {}",
            plain_name(text("display_name"))
        );
        let _ = writeln!(beside, "Your name after a yes: {}", plain_name(name));
    }
    if let Some(bio) = &next.bio {
        let words = |bio: &str| {
            if bio.is_empty() {
                "> (nothing)".to_owned()
            } else {
                quoted(bio)
            }
        };
        let _ = writeln!(
            beside,
            "What you say of yourself now:\n{}",
            words(text("bio"))
        );
        let _ = writeln!(
            beside,
            "What you say of yourself after a yes:\n{}",
            words(bio)
        );
    }
    if let Some(avatar) = avatar {
        let there = if Picture::is_there(now) {
            "one"
        } else {
            "none"
        };
        let next = match avatar {
            Avatar::Removed => "none".to_owned(),
            Avatar::File { .. } => format!(
                "the new one that {persona} is to show you in this chat. It is in the gallery of \
                 {persona}, too."
            ),
        };
        let _ = writeln!(beside, "Your picture there now: {there}");
        let _ = writeln!(beside, "Your picture after a yes: {next}");
    }
    beside.push_str("Everybody in the organization sees this.");
    let slides = avatar.and_then(|avatar| match avatar {
        Avatar::File { asset_id, .. } => Some(json!({ "cards": [{
            "type": "photo",
            "url": format!("/media/{asset_id}"),
            "caption": "Your picture after a yes",
        }] })),
        Avatar::Removed => None,
    });
    Ask {
        payload: slides,
        title: format!("Change your profile in {org_id}?"),
        question: json!(format!(
            "{persona} asks to change what the others in {org_id} see of you."
        )),
        context: json!(beside),
        yes_label: json!("Change"),
        no_label: json!("Leave as it is"),
        by_host: true,
        ..Ask::default()
    }
}

/// Writes it with the owner's own sign-in, on top of the profile they had at this revision and of
/// no other. The words go first: its server takes them on top of that revision alone, and a picture
/// on top of whatever is there.
pub(super) async fn written(
    app: &App,
    org_id: &str,
    (words, picture): (Words, Option<Picture>),
    revision: u64,
) -> Result<Value, OrgRefusal> {
    let (orgs, org) = (app.org.clone(), org_of(app, org_id)?);
    beside(move || {
        let server = orgs.device(&org)?;
        let speaks = words != Words::default();
        let mut me = if speaks {
            server.patch_over("/v1/me", &words.fields(), revision)?
        } else {
            server.get("/v1/me")?
        };
        if !speaks && me["profile_revision"].as_u64() != Some(revision) {
            let why = "The profile was changed meanwhile. Look at it before you try again.";
            return Err(OrgRefusal::new(412, "stale_revision", why));
        }
        // It is changed there. Where that cannot be written down here it is looked up again.
        if speaks && let Err(why) = orgs.is_called(&org, &me) {
            eprintln!(
                "clarp-host: a new name in {} was not kept: {}",
                org.org_id(),
                why.message
            );
        }
        if let Some(picture) = picture {
            let brought = picture.brought(&server);
            me = brought.map_err(|why| if speaks { half_done(why) } else { why })?;
        }
        Ok(me)
    })
    .await
}

/// Whether some of what was asked for was done before it was refused.
pub(super) const CHANGED: &str = "changed";

fn half_done(why: OrgRefusal) -> OrgRefusal {
    let told = format!(
        "What you are called or say of yourself is changed. The picture is not, as far as this \
         computer knows: {}",
        why.message
    );
    OrgRefusal::new(why.status, &why.code, told).with(CHANGED, true)
}

/// Looks up what the owner is called there now. The agents that sit in rooms there know them by
/// that, and most change it in an app.
pub(super) fn look_up_owner(app: &App, org: &Arc<Membership>) {
    let (orgs, org) = (app.org.clone(), org.clone());
    tokio::spawn(async move {
        let of = org.clone();
        let looked = beside(move || {
            let me = of.server().get("/v1/me")?;
            orgs.is_called(&of, &me)
        });
        if let Err(why) = looked.await {
            eprintln!(
                "clarp-host: what the owner is called in {} was not looked up: {}",
                org.org_id(),
                why.message
            );
        }
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
