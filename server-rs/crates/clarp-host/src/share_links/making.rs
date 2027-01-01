//! Making a link: what of an artifact goes, and what does not.

use std::fs;
use std::sync::Arc;

use axum::http::StatusCode;
use clarp_kernel::artifacts::for_others;
use clarp_kernel::artifacts::history::shown_payload;
use clarp_kernel::artifacts::shared::Says;
use clarp_org::said::File as Named;
use clarp_org::{Scrub, TakenOut};
use clarp_share::{File, Link, Manifest, Token, VERSION};

use super::kept::{Sent, SentState};
use super::relay::{No, Relay};
use super::sending::Snapshot;
use super::{code, no_secrets, not_kept};
use crate::bound_privacy::Reader;
use crate::edge::{ApiError, App};
use crate::fleet::Member;
use crate::library::{self, sides};
use crate::org::write_private;

/// The longest name somebody sends under.
const NAME_MOST: usize = 80;

/// What was asked for with a new link.
pub(super) struct Wish {
    pub expires_at: i64,
    pub one_person: bool,
    pub from_name: String,
}

/// An artifact as it would go out.
pub(super) struct Outgoing {
    snapshot: Snapshot,
    bytes: u64,
    /// What looks like a key, a password or the like in it. It goes as it is: the one who sends
    /// it is told, and decides.
    pub looks_private: TakenOut,
}

/// One line, without what a screen does not show.
pub(super) fn name(text: &str) -> String {
    let plain: String = text.chars().filter(|ch| !ch.is_control()).collect();
    plain.trim().chars().take(NAME_MOST).collect()
}

async fn holder(app: &App, artifact_id: &str) -> Result<Arc<Member>, ApiError> {
    library::readable(app, &Reader::Owner, artifact_id)
        .await?
        .ok_or_else(|| {
            code(
                StatusCode::NOT_FOUND,
                "no_such_artifact",
                "This artifact is not here any more.",
            )
        })
}

fn conflict(name: &str, words: impl Into<String>) -> ApiError {
    code(StatusCode::CONFLICT, name, words)
}

/// The artifact as its owner is shown it now, with all of its files, or why it cannot be sent.
pub(super) async fn outgoing(
    app: &App,
    artifact_id: &str,
    from_name: &str,
) -> Result<Outgoing, ApiError> {
    let member = holder(app, artifact_id).await?;
    let view = member.agent.view();
    let Some(kept) = view.books.artifacts.get(artifact_id) else {
        return Err(conflict(
            "no_such_artifact",
            "This artifact is not here any more.",
        ));
    };
    // What an organization's agent made, and what came here from an organization's chat. An
    // organization has no way yet to say that it may go out.
    if member.record.org_id.is_some() || kept.there.is_some() {
        return Err(conflict(
            "organization_only",
            "This belongs to an organization, and cannot be sent out of it with a link.",
        ));
    }
    let shown = kept.as_shown();
    if !for_others(&shown.kind) {
        return Err(conflict(
            "not_shareable",
            "This asks you something, or works on your computer alone. It cannot be sent.",
        ));
    }
    // One that came by a link itself goes on as it came.
    let theirs = shown
        .from_outside
        .as_ref()
        .and_then(|from| from.page.as_ref());
    let page = match theirs.or(shown.page.as_ref()) {
        None => None,
        Some(page) => Some(library::page_of(app, page).await.ok_or_else(|| {
            conflict(
                "file_gone",
                "The page of this is no longer on this computer.",
            )
        })?),
    };
    let published = &view.books.media;
    let says = shown.says_itself();
    let says = Says {
        payload: shown_payload(&says.kind, says.payload.clone(), published),
        ..says
    };
    let said = sides::said(&says, page).for_others();
    let (mut files, mut blobs) = (Vec::new(), Vec::new());
    for named in said.files() {
        let id = match named {
            // A file that did not come along with it when it came here.
            Named::Here(id) if id == super::receiving::NOT_HERE => continue,
            Named::Here(id) => id,
            Named::Through { .. } => {
                return Err(conflict(
                    "file_of_organization",
                    "This shows a file of an organization, which cannot be sent with a link.",
                ));
            }
            // It leads nowhere here, and will lead nowhere there.
            Named::There(_) => continue,
        };
        let asset = published.own(&id).ok_or_else(|| {
            conflict(
                "file_of_another",
                format!("This shows the file {id}, which its agent did not publish."),
            )
        })?;
        let name = &asset.source_name;
        if app.blobs.len(&asset.blob()).ok().flatten() != Some(asset.bytes) {
            return Err(conflict(
                "file_gone",
                format!("The file {name} is no longer on this computer."),
            ));
        }
        blobs.push(asset.blob());
        files.push(File {
            id,
            name: name.clone(),
            content_type: asset.mime_type.clone(),
            bytes: asset.bytes,
            sha256: asset.sha256.clone(),
        });
    }
    let (_, looks_private) = said.scrubbed(Scrub::AllButContactDetails, &|_| false);
    let (mut says, page) = sides::says(said);
    if let Some((_, text)) = page {
        says.payload.insert("content".to_owned(), text.into());
    }
    let manifest = Manifest {
        version: VERSION,
        kind: says.kind,
        title: says.title,
        summary: says.summary,
        version_label: says.version_label,
        payload: says.payload,
        from_name: name(from_name),
        sent_at: app.clock.now_ms(),
        files,
    };
    let bytes = clarp_share::sealed_len(&manifest)
        .ok_or_else(|| conflict("too_long", "The text of this is too long to be sent."))?;
    Ok(Outgoing {
        snapshot: Snapshot { manifest, blobs },
        bytes,
        looks_private,
    })
}

fn refused_there(no: No) -> ApiError {
    let No::Refused(why) = no else {
        return code(
            StatusCode::BAD_GATEWAY,
            "unreachable",
            "Pod's share service cannot be reached right now. No link was made.",
        );
    };
    let words = match why.as_str() {
        "share_storage_full" => "Pod's share storage is full right now. No link was made.",
        "share_links_off" => "New links cannot be made right now.",
        "too_many_links" => "Too many links were made from this network in the last hour.",
        "share_too_large" => "This is larger than the service can keep for one link.",
        _ => "Pod's share service refused this link.",
    };
    code(StatusCode::SERVICE_UNAVAILABLE, &why, words)
}

/// Makes a link and answers it once the server has a place for it. The content follows by itself.
pub(super) async fn make(
    app: &App,
    artifact_id: &str,
    wish: Wish,
    made_by: &str,
) -> Result<(Sent, TakenOut), ApiError> {
    let origin = super::origin(app)?.to_owned();
    let place = app.share_links.place()?.clone();
    let now = app.clock.now_ms();
    if wish.expires_at <= now {
        return Err(code(
            StatusCode::BAD_REQUEST,
            "invalid_expiry",
            "The link would be over already. Choose a later time.",
        ));
    }
    let out = outgoing(app, artifact_id, &wish.from_name).await?;
    let link = Link::new().map_err(|_| no_secrets())?;
    let owner = Token::new().map_err(|_| no_secrets())?;
    let claim = link.secrets().claim().map_err(|_| no_secrets())?;
    let row = Sent {
        id: link.id().to_owned(),
        url: link.expose(&origin),
        owner: owner.expose().to_owned(),
        artifact_id: artifact_id.to_owned(),
        made_by: made_by.to_owned(),
        from_name: name(&wish.from_name),
        created_at: now,
        expires_at: wish.expires_at,
        one_person: wish.one_person,
        bytes: out.bytes,
        state: SentState::Sending,
        why: String::new(),
        taken: 0,
        received: 0,
    };
    let (kept, snapshot) = (row.clone(), out.snapshot);
    let made = tokio::task::spawn_blocking(move || {
        Relay::new(&origin)
            .create(
                &kept.id,
                &owner,
                &claim,
                kept.bytes,
                kept.expires_at,
                kept.one_person,
            )
            .map_err(refused_there)?;
        // The snapshot first: a row without one would have nothing to send.
        let written = serde_json::to_vec(&snapshot)
            .map_err(std::io::Error::from)
            .and_then(|bytes| write_private(&place.snapshot(&kept.id)?, &bytes))
            .and_then(|()| place.keep_sent(&kept));
        written.map_err(|why| {
            if let Ok(path) = place.snapshot(&kept.id) {
                let _ = fs::remove_file(path);
            }
            let _ = Relay::new(&origin).end(&kept.id, &owner);
            not_kept(&why)
        })
    });
    made.await.map_err(|_| {
        code(
            StatusCode::INTERNAL_SERVER_ERROR,
            "interrupted",
            "Making the link was interrupted. Try again.",
        )
    })??;
    super::send(app, &row.id);
    super::links_changed(app, artifact_id);
    Ok((row, out.looks_private))
}
