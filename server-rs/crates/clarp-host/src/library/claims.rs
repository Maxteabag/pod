//! A supplied artifact ID has Host-wide scope. The owner's actor checks its
//! own book atomically. Reserve only explicit IDs while checking other books
//! and committing so another actor cannot claim the same ID in that gap.
use super::*;

pub(crate) struct Claim {
    cache: Arc<LibraryCache>,
    id: String,
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut pending = self
            .cache
            .pending_ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((_, count)) = pending.get_mut(&self.id) {
            *count -= 1;
            if *count == 0 {
                pending.remove(&self.id);
            }
        }
    }
}

pub(crate) fn reserve(app: &App, id: &str, agent: &str) -> Result<Option<Claim>, ApiError> {
    if id.is_empty() {
        return Ok(None);
    }
    let cache = app.library_cache.clone();
    {
        let mut pending = cache
            .pending_ids
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (owner, count) = pending
            .entry(id.to_owned())
            .or_insert_with(|| (agent.to_owned(), 0));
        if owner != agent {
            return Err(refused(
                StatusCode::CONFLICT,
                "artifact ID is in use by another agent",
            ));
        }
        *count += 1;
    }
    Ok(Some(Claim {
        cache,
        id: id.to_owned(),
    }))
}

pub(crate) async fn publish(
    member: Arc<Member>,
    want: Want,
    claim: Option<Claim>,
    library_guard: Option<tokio::sync::OwnedMutexGuard<()>>,
) -> Result<Result<Done, Refused>, ApiError> {
    if claim.is_none() && library_guard.is_none() {
        return Ok(member.agent.artifact(want).await?);
    }
    // Once sent, a disconnected HTTP client cannot cancel an actor append.
    // Keep the reservation until its answer, even when that client has gone.
    tokio::spawn(async move {
        let _claim = claim;
        let _library_guard = library_guard;
        member.agent.artifact(want).await
    })
    .await
    .map_err(|_| {
        refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            "artifact publication interrupted",
        )
    })?
    .map_err(ApiError::from)
}
