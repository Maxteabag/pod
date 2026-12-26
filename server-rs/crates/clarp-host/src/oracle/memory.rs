//! The memory of the Oracle's threads, as this Host keeps it.
//!
//! The memory is the kernel's ([`clarp_kernel::oracle::threads`]): which thread a call goes
//! on in and which connection has it, what was kept of the talk, the actions that were begun,
//! the work of a thread and what its voice was told of. Here it is kept with the Host, row by
//! row under the kinds the kernel names: read from what was kept the first time it is asked
//! for, asked by one question at a time, and what a question changed is written before
//! anybody is told.

use std::collections::HashMap;

use axum::extract::{Query, State};
use axum::http::{StatusCode, header::CACHE_CONTROL};
use axum::response::IntoResponse;
use axum::{Extension, Json};
use clarp_kernel::oracle::threads::{
    BEGUN, Begun, LINKED, Linked, Memory, PAST, Past, THREADS, TOLD, Thread, Told, page,
};
use serde_json::{Value, json};

use crate::agent::Unavailable;
use crate::edge::{ApiError, App, Principal};

/// What this desk keeps, declared once (`kept.rs`). Listed whole at the first question, not at
/// the start (the threads are kept for ever): judged when read, each as the row the memory reads.
pub(crate) const KEPT: &[crate::kept::Kind] = &[
    crate::kept::Kind::book(
        THREADS,
        crate::kept::Key::Plain,
        crate::kept::fits::<Thread>,
    )
    .when_read(),
    crate::kept::Kind::book(BEGUN, crate::kept::Key::Plain, crate::kept::fits::<Begun>).when_read(),
    crate::kept::Kind::book(LINKED, crate::kept::Key::Plain, crate::kept::fits::<Linked>)
        .when_read(),
    crate::kept::Kind::book(TOLD, crate::kept::Key::Plain, crate::kept::fits::<Told>).when_read(),
    crate::kept::Kind::book(PAST, crate::kept::Key::Plain, crate::kept::fits::<Past>).when_read(),
];

/// The memory, read from what was kept the first time it is asked for.
async fn opened<'a>(
    app: &App,
    held: &'a mut Option<Memory>,
) -> Result<&'a mut Memory, Unavailable> {
    if held.is_none() {
        let mut rows: Vec<(&'static str, Value)> = Vec::new();
        for kind in [THREADS, BEGUN, LINKED, TOLD] {
            for (_, row) in app.fleet.kept_listed(kind).await? {
                rows.extend(
                    serde_json::from_slice::<Value>(&row)
                        .ok()
                        .map(|row| (kind, row)),
                );
            }
        }
        *held = Some(Memory::kept(rows.iter().map(|(kind, row)| (*kind, row))));
    }
    Ok(held.get_or_insert_with(Memory::default))
}

/// The memory for one question. What the question changed in it is written when it is
/// answered, whatever it was answered.
pub(super) async fn with_memory<T>(
    app: &App,
    ask: impl FnOnce(&mut Memory) -> T,
) -> Result<T, Unavailable> {
    let mut held = app.oracle.threads.lock().await;
    let memory = opened(app, &mut held).await?;
    let answered = ask(memory);
    for kept in memory.written() {
        let row = match &kept.row {
            Some(row) => {
                let written = serde_json::to_vec(row);
                Some(written.map_err(|error| Unavailable::new(error.to_string()))?)
            }
            None => None,
        };
        app.fleet.keep(kept.kind, kept.id, row).await?;
    }
    Ok(answered)
}

/// How many messages a part of a transcript has where the caller does not say, and at most.
const PAGE: usize = 100;
const PAGE_MOST: usize = 500;

/// `GET /oracle/transcript`: the caller's own threads, the last written first; with
/// `thread_id`, the talk of one, the newest part first and what is before it by `before`.
pub(super) async fn transcript(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Query(asked): Query<HashMap<String, String>>,
) -> Result<impl IntoResponse, ApiError> {
    let owner = crate::calls::caller(&principal)?;
    let number = |name: &str| -> Result<Option<usize>, ApiError> {
        let said = asked.get(name).map(|said| said.parse::<usize>());
        said.transpose()
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, format!("{name} is a number")))
    };
    let (before, limit) = (number("before")?, number("limit")?);
    let limit = limit.unwrap_or(PAGE).clamp(1, PAGE_MOST);
    let told = if let Some(id) = asked.get("thread_id").filter(|id| !id.is_empty()) {
        // The thread is read first: a fragment that leaves it meanwhile is still in it here.
        let thread = with_memory(&app, |memory| {
            let mut own = memory.owned_by(&owner).into_iter();
            own.find(|thread| thread.thread_id == *id).cloned()
        })
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Oracle conversation unavailable"))?;
        let past = app.fleet.kept_listed(PAST).await?;
        let past = past
            .iter()
            .filter_map(|(_, row)| serde_json::from_slice::<Past>(row).ok())
            .collect();
        let shown = page(&thread, past, before, limit);
        json!({
            "thread": thread.listed(),
            "messages": shown.messages,
            "typed": thread.typed().as_array().cloned().unwrap_or_default(),
            "next_before": shown.before,
        })
    } else {
        let threads = with_memory(&app, |memory| {
            let own = memory.owned_by(&owner).into_iter();
            own.take(limit).map(Thread::listed).collect::<Vec<_>>()
        });
        json!({ "threads": threads.await? })
    };
    Ok(([(CACHE_CONTROL, "private, no-store")], Json(told)))
}
