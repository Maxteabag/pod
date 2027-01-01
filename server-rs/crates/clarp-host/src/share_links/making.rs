//! Making a link: what of an artifact goes, and what does not.

use std::fs;
use std::sync::Arc;

use axum::http::StatusCode;
use clarp_kernel::artifacts::history::shown_payload;
use clarp_kernel::artifacts::shared::Says;
use clarp_kernel::artifacts::{Artifact, as_text, for_others};
use clarp_kernel::goals::GoalBook;
use clarp_org::said::File as Named;
use clarp_org::{Scrub, TakenOut};
use clarp_share::{File, Link, Manifest, Token, VERSION};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use super::kept::{Sent, SentState};
use super::relay::{No, Relay};
use super::sending::Snapshot;
use super::{bare, code, no_secrets, not_kept, words};
use crate::bound_privacy::Reader;
use crate::edge::{ApiError, App};
use crate::fleet::Member;
use crate::library::{self, sides};

/// Why no link is made where something could not be looked through and nobody said that it may go.
pub(super) const UNCHECKED: &str = "unchecked";

/// What was asked for with a new link.
pub(super) struct Wish {
    pub expires_at: i64,
    pub one_person: bool,
    pub from_name: String,
    /// What the artifact said when its user was asked ([`Outgoing::says`]), where they were.
    pub says: Option<String>,
    /// The question they said yes to, where they were asked.
    pub asked: String,
    /// What could not be looked through and goes all the same, by [`Told::unchecked_as`]: the
    /// user was told of these.
    pub unchecked: String,
}

/// An artifact as it would go out.
pub(super) struct Outgoing {
    /// Whose it is.
    agent_id: String,
    snapshot: Snapshot,
    bytes: u64,
    pub told: Told,
    /// What goes out, in one word that is another as soon as any of it is.
    pub says: String,
}

/// What whoever sends it is told of it before.
#[derive(Default)]
pub(super) struct Told {
    /// What looks like a key, a password or the like in it. It goes as it is: the one who sends
    /// it is told, and decides.
    pub looks_private: TakenOut,
    /// It is drawn from parts here, and goes as the text that can be read in it.
    pub as_text: bool,
    /// Where or with what its photos and films were taken stays here.
    pub taken_out: bool,
    /// It is shared as the file it is, and that says where it was taken.
    pub contains_place: bool,
    /// Each of its pictures and films that cannot be looked through for where it was taken, by
    /// what it is.
    pub unchecked: Vec<String>,
}

impl Outgoing {
    pub(super) fn title(&self) -> &str {
        &self.snapshot.manifest.title
    }
}

impl Told {
    /// One word for all that could not be looked through, and another as soon as one of them is
    /// another: a yes is to these alone. Empty where there is nothing.
    pub(super) fn unchecked_as(&self) -> String {
        if self.unchecked.is_empty() {
            return String::new();
        }
        let mut all: Vec<&str> = self.unchecked.iter().map(String::as_str).collect();
        all.sort_unstable();
        format!("{:x}", Sha256::digest(all.join(" ")))
    }

    pub(super) fn row(&self) -> Value {
        json!({
            "looks_private": self.looks_private.row(),
            "as_text": self.as_text,
            "taken_out": self.taken_out,
            "contains_place": self.contains_place,
            "unchecked": match self.unchecked.len() {
                0 => Value::Null,
                count => json!({ "count": count, "as": self.unchecked_as() }),
            },
        })
    }
}

/// One line, without what a screen does not show.
pub(super) fn name(text: &str) -> String {
    let plain: String = text.chars().filter(|ch| !ch.is_control()).collect();
    plain.trim().to_owned()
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

/// A plan, a widget or a layout, as the document it is sent as.
fn text_of(shown: &Artifact, goals: &GoalBook, now: i64) -> Result<Says, ApiError> {
    let text = as_text::as_text(shown, goals, now).ok_or_else(|| {
        conflict(
            "nothing_to_read",
            "There is nothing in this that could be read elsewhere.",
        )
    })?;
    Ok(Says {
        kind: "document".to_owned(),
        title: shown.title.clone(),
        summary: shown.summary.clone(),
        payload: Map::from_iter([("content".to_owned(), text.into())]),
        ..Says::default()
    })
}

/// A file is never another under the same name.
fn one_word(says: &Says, files: &[File]) -> Result<String, ApiError> {
    let files: Vec<&str> = files.iter().map(|file| file.id.as_str()).collect();
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &(says, files)).map_err(|why| not_kept(&why.into()))?;
    Ok(format!("{:x}", digest.finalize()))
}

/// The artifact as its owner is shown it now, with all of its files, or why it cannot be sent. Where it
/// is not `sent`, this only answers whether it could be.
pub(super) async fn outgoing(
    app: &App,
    artifact_id: &str,
    from_name: &str,
    sent: bool,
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
    let as_text = as_text::KINDS.contains(&shown.kind.as_str());
    if !as_text && !for_others(&shown.kind) {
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
    let says = match as_text {
        true => text_of(&shown, &view.books.goals, app.clock.now_ms())?,
        false => shown.says_itself(),
    };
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
    let says_now = one_word(&says, &files)?;
    // A file is shared as what it is. Every other kind shows its photos and films.
    let original = says.payload.get("url").and_then(Value::as_str);
    let original = original.filter(|_| says.kind == "file");
    let original = original.and_then(|url| url.strip_prefix("/media/"));
    let original = original.map(str::to_owned);
    let (store, content) = (app.blobs.clone(), says.payload.remove("content"));
    let looked = tokio::task::spawn_blocking(move || {
        let mut bared = bare::files(&store, &blobs, &mut files, original.as_deref(), sent)?;
        let without = match content.as_ref().and_then(Value::as_str) {
            Some(text) => bare::in_text(text, &mut bared)?,
            None => None,
        };
        let content = without.map(Value::from).or(content);
        Ok::<_, ApiError>((bared, files, blobs, content))
    });
    let (bared, files, blobs, content) = looked.await.map_err(|_| interrupted())??;
    says.payload
        .extend(content.map(|content| ("content".to_owned(), content)));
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
    let bytes = clarp_share::sealed_len(&manifest).ok_or_else(|| {
        conflict(
            "file_gone",
            "The files of this cannot be told apart on this computer.",
        )
    })?;
    Ok(Outgoing {
        agent_id: member.record.agent_id.clone(),
        snapshot: Snapshot {
            manifest,
            blobs,
            parts: bared.parts,
        },
        bytes,
        told: Told {
            looks_private,
            as_text,
            taken_out: bared.taken_out,
            contains_place: bared.contains_place,
            unchecked: bared.unchecked,
        },
        says: says_now,
    })
}

fn interrupted() -> ApiError {
    code(
        StatusCode::INTERNAL_SERVER_ERROR,
        "interrupted",
        "Making the link was interrupted. Try again.",
    )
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
) -> Result<(Sent, Told), ApiError> {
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
    let out = outgoing(app, artifact_id, &wish.from_name, true).await?;
    if wish.says.is_some_and(|says| says != out.says) {
        return Err(conflict(
            "changed",
            "It was changed after the question was put, and the answer was to what it said then.",
        ));
    }
    // Only the user can say that it may go all the same, and only of what they were told.
    if out.told.unchecked_as() != wish.unchecked && !out.told.unchecked.is_empty() {
        return Err(conflict(
            UNCHECKED,
            words::unchecked(out.told.unchecked.len()).en,
        ));
    }
    let link = Link::new().map_err(|_| no_secrets())?;
    let owner = Token::new().map_err(|_| no_secrets())?;
    let claim = link.secrets().claim().map_err(|_| no_secrets())?;
    let row = Sent {
        id: link.id().to_owned(),
        url: link.expose(&origin),
        owner: owner.expose().to_owned(),
        artifact_id: artifact_id.to_owned(),
        agent_id: out.agent_id,
        made_by: made_by.to_owned(),
        asked: wish.asked,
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
        let written = place
            .keep_snapshot(&kept.id, &snapshot)
            .and_then(|()| place.keep_sent(&kept));
        written.map_err(|why| {
            if let Ok(path) = place.snapshot(&kept.id) {
                let _ = fs::remove_file(path);
            }
            let _ = Relay::new(&origin).end(&kept.id, &owner);
            not_kept(&why)
        })
    });
    made.await.map_err(|_| interrupted())??;
    super::send(app, &row.id);
    super::links_changed(app, artifact_id);
    Ok((row, out.told))
}
