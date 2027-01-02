//! The end of something of this member's at an organization that is not on this computer: it was
//! thrown away here while others read it there, or came there from another computer of theirs.
//!
//! The organization has the only one there is, so nothing is left of it afterwards, and what others
//! made of it goes too. Its owner in person does that, and an agent that they told to. Otherwise an
//! agent asks them, and they read on the card what it means.

use serde_json::{Map, Value, json};

use super::meant::Meant;
use super::theirs::{Theirs, local_id};
use super::thrown_away::Ends;
use super::{Shared, by_hand, cards, holders};
use crate::bound_privacy::{Change, Reader, asked_no_more};
use crate::edge::App;
use crate::org::ask::SAY_SO;
use crate::org::routes::org_of;
use crate::org::server::OrgRefusal;
use crate::org::who::{Asker, Wants};

/// What cannot be taken back.
const SEEN: &str = "What somebody has read, saved or quoted before that cannot be taken back.";

/// `DELETE /orgs/{org_id}/artifacts/{id}`: has an artifact of this member's be there no more. One
/// that is on this computer is shared no more, as with every other way to ask for that, and stays
/// here with all of its versions.
pub(super) async fn asked(
    app: &App,
    asker: &Asker,
    org_id: &str,
    id: &str,
) -> Result<Value, OrgRefusal> {
    asker.may(app, Wants::Into(org_id))?;
    // What an archived agent made is on this computer too, and with it what others made of it.
    holders::open(app).await;
    let shared_there = |shared: &Shared| shared.link().is_some_and(|link| link.org_id == org_id);
    let here = Shared::find(app, id).filter(shared_there);
    if let Some(shared) = here.or_else(|| Shared::of_org(app, org_id, id)) {
        let mut stop = Map::new();
        stop.insert("stop".to_owned(), json!(true));
        stop.insert("org_id".to_owned(), json!(org_id));
        return by_hand::change(app, asker, &shared.artifact.artifact_id, &stop).await;
    }
    let meant = Meant::of(app, org_id, id)?;
    meant.opens(app, asker).await?;
    let sharing = meant.read(app, "/sharing").await?;
    if sharing["owner_user_id"] != meant.org.joined().user_id.as_str() {
        let why = "This artifact is somebody else's: only whoever shared it ends that.";
        return Err(OrgRefusal::new(403, "not_artifact_owner", why));
    }
    asker.is_confirmed(app).await?;
    let in_person = asker.0 == Reader::Owner && !crate::client_control::controlled();
    if !in_person && (crate::client_control::controlled() || !asker.is_told_to(app).await?) {
        let title = meant.title().await?;
        return cards::ask_removal(
            app,
            &asker.for_artifact_change(app),
            org_id,
            &meant.id,
            &title,
        )
        .await;
    }
    let waits = removes(app, org_id, &meant.id).await?;
    asked_no_more(app, |asked| {
        matches!(asked, Change::Removal { org_id: org, artifact_id, .. }
            if org == org_id && *artifact_id == meant.id)
    })
    .await;
    let mut note = match &waits {
        None => SEEN.to_owned(),
        Some(why) => format!("It is there still. {}", why.later(org_id, "It is removed")),
    };
    if !in_person {
        note += &format!(" {SAY_SO}");
    }
    Ok(json!({
        "ok": true,
        "org_id": org_id,
        "org_artifact_id": meant.id,
        "removed": waits.is_none(),
        "note": note,
    }))
}

/// Has it be there no more, as its owner wants. That is written down first, so that it is done also
/// where this Host ends in the middle. Answers what it waits for, where it cannot be done now.
async fn removes(app: &App, org_id: &str, id: &str) -> Result<Option<OrgRefusal>, OrgRefusal> {
    let org = org_of(app, org_id)?;
    let local = local_id(org_id, id);
    let _one = app.org.desk().one(&local).lock_owned().await;
    let theirs = Theirs::of(&app.org, org_id)?;
    theirs
        .note(id, |known| known.ends = Some(Ends::for_all()))
        .await?;
    match Ends::for_all()
        .finish(app, &org, theirs.clone(), id.to_owned())
        .await
    {
        Ok(()) => Ok(None),
        Err(why) if why.passing() => {
            app.org.desk().changed(&local);
            Ok(Some(why))
        }
        // It is not to be had at all. Nothing goes on by itself that was refused in person.
        Err(why) => {
            theirs.note(id, |known| known.ends = None).await?;
            Err(why)
        }
    }
}

/// The same, as its owner said yes to on a card. It may be here again by then: from here it is
/// shared no more in its own way.
pub(in crate::org) async fn removed(app: &App, org_id: &str, id: &str) -> Result<(), OrgRefusal> {
    holders::open(app).await;
    if let Some(shared) = Shared::of_org(app, org_id, id) {
        return super::ended(app, &shared.artifact.artifact_id, false).await;
    }
    removes(app, org_id, id).await.map(|_| ())
}
