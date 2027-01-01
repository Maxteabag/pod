//! Who an item on the panel belongs to. It decides which history it has, who
//! hears an answer to it, and whether it is still the one that was opened.

use clarp_core::chat_key::names_shared;
use clarp_engine::Engine;
use serde_json::Value;

use super::super::canvas::CanvasKey;
use super::super::{CURRENT_MESSAGE, LIST_SESSION, MessageContext};
use crate::artifacts_view::row_owner;
use crate::people_view::shelf;
use crate::{App, ArtifactPanelBridge, control};

/// The chat whose artifacts are listed beside what the panel shows: the one
/// that it came from, whichever chat is in front by now. `read` is what it
/// shows, and `own` the artifact of one's own that this is an earlier version
/// of.
pub(in crate::artifact_panel) fn chat_of_panel(
    app: &App, bridge: &ArtifactPanelBridge<'_>, own: Option<&str>, read: &str,
) -> String {
    let published = |id: &str| {
        let engine = app.engine.borrow();
        engine.artifact_row(id).and_then(|row| row["session"].as_str().map(str::to_owned))
    };
    let mode = bridge.get_mode();
    match (mode.as_str(), own) {
        ("report" | "pdf" | "image" | "form" | "audio" | "native_ui", Some(own)) => published(own).unwrap_or_default(),
        ("native_ui", None) => app.engine.borrow().native_canvas().map(|canvas| canvas.session.clone()).unwrap_or_default(),
        ("list", _) if bridge.get_open() || bridge.get_aux_tab() == "canvas" => LIST_SESSION.with_borrow(Clone::clone),
        ("report" | "pdf" | "image" | "form" | "audio", None) if names_shared(read) => {
            let last = LIST_SESSION.with_borrow(Clone::clone);
            shelf::around(app, read, &last)
        }
        ("report" | "pdf" | "image" | "form" | "audio", None) if !read.is_empty() =>
            crate::updates_view::current_report_session(read).or_else(|| published(read)).unwrap_or_default(),
        ("report", _) if CURRENT_MESSAGE.with_borrow(Option::is_some) =>
            CURRENT_MESSAGE.with_borrow(|message| message.as_ref().map(|from| from.session.clone())).unwrap_or_default(),
        // A table or a piece of code came from the chat beside the panel.
        _ => control::composer_chat(app).map(|chat| app.name_for(&chat)).unwrap_or_default(),
    }
}

/// Names what an organization shares by who keeps it, and what is one's own
/// by its computer, chat and agent. What was one's own before ends with the
/// connection to its computer.
pub(in crate::artifact_panel) fn artifact_key(engine: &Engine, id: &str, row: &Value) -> Option<CanvasKey> {
    match engine.shared_keeper(id) {
        Some(_) if row["artifact_id"] != id => None,
        Some(keeper) if keeper.org().is_none() =>
            Some(CanvasKey::scoped(&["earlier", &keeper.scope], Some(engine.media_pairing_for(id)?))),
        Some(keeper) => Some(CanvasKey::scoped(&["shared", &keeper.scope], None)),
        None => Owner::resolve(engine, id, row)?.key(id, row),
    }
}

/// Names a shared artifact for good in what this computer keeps of it.
pub(crate) fn kept_scope(engine: &Engine, id: &str) -> Option<String> {
    Some(artifact_key(engine, id, engine.artifact_row(id)?.as_ref())?.scope)
}

pub(in crate::artifact_panel) struct Owner<'a> {
    pub server: &'a str,
    pub origin: String,
    pub pairing: Option<clarp_engine::MediaPairing>,
    pub peer: bool,
    pub agent: &'a str,
}

impl<'a> Owner<'a> {
    pub fn resolve(engine: &'a Engine, id: &str, row: &Value) -> Option<Self> {
        Some(Self::from_engine(engine, row_owner(engine, id, row)?, row))
    }

    pub fn from_engine(engine: &'a Engine, owner: &'a Engine, row: &Value) -> Self {
        Self {
            server: owner.server_id(),
            origin: owner.form_event_origin(),
            pairing: owner.media_pairing_for(""),
            peer: !std::ptr::eq(owner, engine),
            agent: agent_id(engine, row["session"].as_str().unwrap_or_default()),
        }
    }

    pub fn key(&self, id: &str, row: &Value) -> Option<CanvasKey> {
        if id.is_empty()
            || row["artifact_id"].as_str() != Some(id)
            || (self.server.is_empty() && self.pairing.is_none())
            || self.origin.is_empty()
        {
            return None;
        }
        // The merged list qualifies a peer's session. A conflicting bare-ID
        // lookup cannot confer that peer's authority on a primary row.
        let session = row["session"].as_str().unwrap_or_default();
        if !session.is_empty()
            && clarp_core::all_hosts::split(session).map(|(peer, _)| peer)
                != self.peer.then_some(self.server)
        {
            return None;
        }
        let publisher = row["agent_id"].as_str().unwrap_or_default();
        Some(CanvasKey::scoped(
            &["artifact", self.server, &self.origin, session, self.agent, publisher, id],
            self.pairing.clone(),
        ))
    }
}

fn agent_id<'a>(engine: &'a Engine, session: &str) -> &'a str {
    engine.roster().find(session).map_or("", |agent| agent.agent_id.as_str())
}

fn chat_session(session: &str) -> bool {
    let local = clarp_core::all_hosts::split(session).map_or(session, |(_, local)| local);
    !local.trim().is_empty() && !local.starts_with('@')
}

/// A pane can outlive its connection. Qualify primary chats too, since their
/// bare session and message IDs can recur on a different Host.
pub(in crate::artifact_panel) fn chat_key(engine: &Engine, session: &str, message: &str) -> Option<CanvasKey> {
    if !chat_session(session) {
        return None;
    }
    let origin = clarp_core::all_hosts::split(session)
        .map_or_else(|| engine.form_event_origin(), |(server, _)| server.to_owned());
    Some(CanvasKey::scoped(
        &["message", &origin, session, agent_id(engine, session), message],
        Some(engine.media_pairing_for(session)?),
    ))
}

pub(in crate::artifact_panel) fn artifact_recipient(
    engine: &Engine,
    key: &CanvasKey,
    owner: &Owner<'_>,
    id: &str,
    row: &Value,
) -> Option<String> {
    let session = row["session"].as_str()?;
    let agent = clarp_core::all_hosts::split(owner.agent).map_or(owner.agent, |(_, local)| local);
    if !chat_session(session)
        || row["agent_id"].as_str().is_some_and(|id| !id.is_empty() && id != agent)
        || owner.key(id, row).as_ref() != Some(key)
        || key.pairing.as_ref()? != &engine.media_pairing_for(session)?
    {
        return None;
    }
    Some(session.to_owned())
}

pub(in crate::artifact_panel) fn message_current(engine: &Engine, key: &CanvasKey, ctx: &MessageContext) -> bool {
    chat_key(engine, &ctx.session, &ctx.message_id).as_ref() == Some(key)
}
