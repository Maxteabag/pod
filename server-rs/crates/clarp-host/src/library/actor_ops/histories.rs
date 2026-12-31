//! What of an artifact is kept beside the log, and how its history is written: the pages of
//! reports, and what every revision said.

use super::*;

/// A page as it is kept, whole. On a thread that may wait for the disk.
pub(crate) fn kept_page(pages: &dyn Blobs, page: &Page) -> Option<String> {
    let most = usize::try_from(page.bytes).ok()?;
    let bytes = pages.read(&page.blob(), 0, most.checked_add(1)?).ok()?;
    if bytes.len() != most || format!("{:x}", Sha256::digest(&bytes)) != page.sha256 {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// The payload a revision kept, whole. On a thread that may wait for the disk.
pub(crate) fn kept_body(bodies: &dyn Blobs, body: &Blob) -> Option<Map<String, Value>> {
    let most = usize::try_from(body.size).ok()?;
    let bytes = bodies.read(&body.name(), 0, most.checked_add(1)?).ok()?;
    if Blob::of(&bytes) != *body {
        return None;
    }
    history::payload_of(&bytes)
}

/// Who makes a change that is asked for, and what is known of it.
pub(super) fn change_of(want: &Want) -> Change<'_> {
    let (by, restored_from, published) = match want {
        Want::Story(_, _, by) | Want::Create { by, .. } | Want::SpecPublish(_, by) => {
            (by, None, true)
        }
        Want::Update { edit, .. } => (&edit.by, None, edit.published),
        Want::Restore { edit, revision, .. } => (&edit.by, Some(*revision), true),
        // The others change nothing of what an artifact says.
        _ => (&Author::Unknown, None, false),
    };
    Change {
        by,
        restored_from,
        published,
        page: None,
    }
}

/// Writes down what a change makes of the artifact's history, and answers the rows for the log.
/// What a revision said is kept before the log names it: no row is ever about bytes that are not
/// there.
pub(super) fn chronicled(
    actor: &Actor,
    artifact: &mut Artifact,
    change: &Change<'_>,
    blobs: &dyn Blobs,
) -> Result<Vec<RevisionRecord>, ActorError> {
    let read = |page: &Page| kept_page(blobs, page);
    let book = actor.artifacts();
    kept_revisions(
        book.chronicle(artifact, change, actor.media(), &read),
        blobs,
    )
}

/// Keeps what these revisions said, and answers their rows for the log.
pub(crate) fn kept_revisions(
    fresh: Vec<Fresh>,
    blobs: &dyn Blobs,
) -> Result<Vec<RevisionRecord>, ActorError> {
    let kept = |Fresh { record, body }: Fresh| {
        let put = blobs.put(&record.revision.body.name(), &body);
        put.map_err(|error| ActorError::Io(format!("a revision was not kept: {error}")))?;
        Ok(record)
    };
    fresh.into_iter().map(kept).collect()
}

/// Keeps the pages of reports before anything that names them is written: what the log says of a
/// report never names a page that is not there.
pub(super) fn keep_pages(blobs: &dyn Blobs, texts: &[(Page, String)]) -> Result<(), ActorError> {
    for (named, content) in texts {
        blobs
            .put(&named.blob(), content.as_bytes())
            .map_err(|error| ActorError::Io(format!("a report's page was not kept: {error}")))?;
    }
    Ok(())
}

/// Writes down what became of an artifact in the organization it is shared with, in one append:
/// what others made there, the numbers revisions have there, and how the two stand now.
pub(super) fn became_there(
    actor: &mut Actor,
    record: &AgentRecord,
    (artifact_id, linked, texts): (&str, &Linked, &[(Page, String)]),
    blobs: &dyn Blobs,
    mut outs: Vec<Outputs>,
    now: i64,
) -> Result<Carried, ActorError> {
    let read = |page: &Page| {
        let new = texts.iter().find(|(new, _)| new == page);
        new.map(|(_, text)| text.clone())
            .or_else(|| kept_page(blobs, page))
    };
    let book = actor.artifacts();
    let written = book.linked(artifact_id, linked, now, actor.media(), &read);
    let written = match written {
        Ok(written) => written,
        Err(refused) => {
            return Ok(Carried {
                said: Err(refused),
                outs,
                taken_back: None,
            });
        }
    };
    let changed = book.get(artifact_id) != Some(&written.artifact) || written.marked.is_some();
    if changed {
        keep_pages(blobs, texts)?;
        let mut revisions = kept_revisions(written.fresh, blobs)?;
        revisions.extend(written.marked);
        let artifacts = [written.artifact.clone()];
        let news = Kept {
            revisions: &revisions,
            ..kept(&artifacts)
        };
        outs.push(actor.keep(&news, now)?);
    }
    let done = Done::of(&written.artifact, record, actor.goals(), now);
    Ok(Carried {
        said: Ok(Done { changed, ..done }),
        outs,
        taken_back: None,
    })
}
