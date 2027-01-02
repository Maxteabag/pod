//! Whose a request of an app is, by what an agent still has open there.

use super::*;

/// Snapshot at admission. A receipt for one command never changes another.
/// Commands without a receipt retain the queue's existing one-day expiry.
pub(in crate::client_control) async fn controls(
    app: &App,
    key: &str,
    path: &str,
) -> Result<attribution::Control> {
    let _guard = app.client_control.writer.lock().await;
    let index = Index::load(app).await?;
    let mut result = attribution::Control::default();
    if index
        .0
        .iter()
        .any(|e| e.draft && e.delivered && e.sign_in.as_deref() == Some(key))
    {
        result.key = Some(key.to_owned());
    }
    let now = app.clock.now_ms();
    for entry in index.0.iter().rev() {
        let Some(sender) = &entry.source else {
            continue;
        };
        if (!entry.pending && !entry.expired_tail(now))
            || !entry.delivered
            || entry.sign_in.as_deref() != Some(key)
        {
            continue;
        }
        let cmd = record(app, &entry.id).await?;
        if entry.narrowed
            && entry.agent_id.is_none()
            && let Some(id) = cmd["params"]["id"].as_str()
            && path
                .strip_prefix("/decisions/")
                .and_then(|p| p.split('/').next())
                != Some(id)
        {
            continue;
        }
        let chat = entry.narrowed.then(|| entry.agent_id.clone()).flatten();
        result.all |= chat.is_none();
        let supplied = match cmd["action"].as_str() {
            Some("agent.prompt") => cmd["params"]["prompt"].as_str(),
            Some("composer.set" | "composer.send" | "composer.append") => {
                cmd["params"]["text"].as_str()
            }
            _ => None,
        };
        result.commands.push((
            entry.agent_id.clone(),
            sender.clone(),
            supplied.map(str::to_owned),
        ));
    }
    Ok(result)
}

/// A completed pointer or keyboard command has no draft. A composer
/// draft can only be consumed by matching words for its original agent.
pub(in crate::client_control) async fn take_draft(
    app: &App,
    key: &str,
    target: &str,
    words: &str,
) -> Result<(bool, Option<clarp_kernel::conversation::Sender>)> {
    let _guard = app.client_control.writer.lock().await;
    let mut index = Index::load(app).await?;
    let mut found = None;
    let mut matched = false;
    for entry in index.0.iter_mut().rev().filter(|e| {
        e.draft
            && e.delivered
            && e.sign_in.as_deref() == Some(key)
            && e.agent_id.as_deref() == Some(target)
    }) {
        let command = record(app, &entry.id).await?;
        let Some(draft) = command["params"]["text"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if words.contains(draft) {
            entry.draft = false;
            matched = true;
            if draft == words.trim() && found.is_none() {
                found = entry.source.clone();
            }
        }
    }
    if matched {
        index.commit(app, vec![]).await?;
    }
    Ok((matched, found))
}
