//! Which artifact the panel shows, who keeps it, and what the person may do
//! with it.

use std::sync::Arc;

use clarp_core::org_client::{ArtifactRole, OrgArtifactSummary, OrgKey};
use clarp_engine::history::HistorySource;
use clarp_engine::sharing::only_place;
use clarp_engine::{MediaPairing, TextOf};
use clarp_presenter::history::Kept;
use serde_json::Value;

use crate::people_view::{names, things};
use crate::share_view::Signs;
use crate::{App, artifacts_view, control};

/// The artifact, and who keeps it.
#[derive(Clone, PartialEq)]
pub(super) enum Of {
    /// One of the person's computers. Its history ends with the connection.
    Own { id: String, session: String, pairing: Option<MediaPairing> },
    Shared { org: OrgKey, id: String },
}

impl Of {
    /// What the window calls `read`. None for what keeps no versions, and for
    /// an ID that two computers have: nobody could say whose it is.
    pub fn read(app: &App, read: &str) -> Option<Self> {
        if let Some((org, id)) = names::named(read) {
            return Some(Self::Shared { org, id });
        }
        let id = names::own(read).unwrap_or_else(|| read.to_owned());
        let engine = app.engine.borrow();
        let row = engine.artifact_row(&id).filter(|row| !id.is_empty() && row["history_revision"].is_u64())?;
        if !artifacts_view::can_use_id(&engine, &id, &row) {
            return None;
        }
        let session = row["session"].as_str().unwrap_or_default().to_owned();
        let pairing = engine.media_pairing_for(&session);
        drop(row);
        Some(Self::Own { id, session, pairing })
    }

    /// Something of its row, as it is now.
    pub fn row<R>(&self, app: &App, read: impl FnOnce(&Value) -> R) -> Option<R> {
        let name = match self {
            Self::Own { id, .. } => id.clone(),
            Self::Shared { org, id } => names::name(org, id),
        };
        app.engine.borrow().artifact_row(&name).map(|row| read(&row))
    }

    pub fn source(&self, app: &App) -> Option<Arc<dyn HistorySource>> {
        match self {
            Self::Own { id, .. } => app.engine.borrow().history_of(id, control::acting().is_some_and(|by| by.is_agent())),
            Self::Shared { org, id } => app.people.borrow().history_of(org, id),
        }
    }

    /// The version that counts now, as far as anybody told. 0 for unknown.
    pub fn newest(&self, app: &App) -> u64 {
        match self {
            Self::Own { .. } => self.row(app, |row| row["history_revision"].as_u64()).flatten(),
            Self::Shared { org, id } => app.people.borrow().known_artifact(org, id).map(|artifact| artifact.revision),
        }
        .unwrap_or_default()
    }

    pub fn may_change(&self, app: &App) -> bool {
        match self {
            // The computer's copy of what somebody else only lets them read.
            Self::Own { .. } => self.row(app, |row| row["org_sync"]["role"] != "view").unwrap_or_default(),
            Self::Shared { org, id } => app.people.borrow().known_artifact(org, id).is_some_and(theirs_to_change),
        }
    }

    /// It is a text, so what is written in it can be kept.
    pub fn is_text(&self, app: &App) -> bool {
        let told = match self {
            Self::Own { .. } => true,
            // One that this app does not know is shown as its words.
            Self::Shared { org, id } => app.people.borrow().known_artifact(org, id).is_some_and(|artifact| artifact.kind.is_empty() || is_text(&artifact.kind)),
        };
        told && self.row(app, |row| row["type"].as_str().is_some_and(is_text) && row["text_file"] != true).unwrap_or_default()
    }

    /// Where this computer keeps what was written in it. None for what is no
    /// text.
    pub fn text(&self, app: &App) -> Option<TextOf> {
        if !self.is_text(app) {
            return None;
        }
        match self {
            Self::Own { id, .. } => app.engine.borrow().own_text(id),
            Self::Shared { org, id } => things::text(app, org, id),
        }
    }

    /// What the window calls version `number` of it.
    pub fn version(&self, number: u64) -> String {
        match self {
            Self::Own { id, .. } => names::earlier(id, number),
            Self::Shared { org, id } => names::version(org, id, number),
        }
    }

    /// Where a copy of something from a chat came from. Nothing for anything
    /// else.
    pub fn copied(&self, app: &App) -> String {
        match self {
            Self::Own { .. } => String::new(),
            Self::Shared { org, id } => Signs::new(app).copied(org, id),
        }
    }

    pub fn kept(&self) -> Kept {
        match self {
            Self::Own { .. } => Kept::Own,
            Self::Shared { .. } => Kept::Shared,
        }
    }

    /// The organization whose members changed it.
    pub fn circle(&self, app: &App) -> Option<OrgKey> {
        let Self::Own { .. } = self else {
            let Self::Shared { org, .. } = self else { return None };
            return Some(org.clone());
        };
        let with = self.row(app, |row| row["org_sync"]["org_id"].as_str().map(str::to_owned)).flatten()?;
        only_place(&app.people.borrow().places(), &with).map(|place| place.org.clone())
    }
}

fn is_text(kind: &str) -> bool {
    matches!(kind, "document" | "research")
}

fn theirs_to_change(artifact: &OrgArtifactSummary) -> bool {
    matches!(artifact.my_role, Some(ArtifactRole::Edit | ArtifactRole::Owner)) && artifact.kind != "call_transcript"
}
