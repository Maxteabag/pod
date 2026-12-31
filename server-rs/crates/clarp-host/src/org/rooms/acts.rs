//! What the Host does for a turn in a room, and what it gives back.
//!
//! Every one of these was let through by the turn's profile. What comes back is what others
//! wrote, so it is quoted like the room itself, and what goes out is scrubbed.

use std::sync::Arc;

use clarp_org::{RoomAction, quoted, scrub_egress};
use serde_json::{Value, json};

use super::{Seat, files};
use crate::edge::App;
use crate::org::members::Membership;
use crate::org::routes::beside;
use crate::org::server::OrgRefusal;

/// How much of one result the model is given.
const RESULT_CHARS: usize = 40_000;
/// How many artifacts a search tells of.
const FOUND_MOST: usize = 20;

/// The Host's hands in one turn.
pub(super) struct Hands<'a> {
    pub app: &'a App,
    pub seat: &'a Seat,
    pub member: Arc<Membership>,
    /// The name the agent's own work carries.
    pub agent: &'a str,
    /// The artifacts it published in this turn: they are shown with its reply.
    pub published: Vec<String>,
}

impl Hands<'_> {
    /// Does one thing. Answers what the model is told of it.
    pub(super) async fn carry_out(&mut self, action: RoomAction) -> String {
        let (what, done) = match action {
            RoomAction::ListFiles => ("list_room_files".to_string(), self.list_files().await),
            RoomAction::ReadFile { name } => {
                let what = format!("read_room_file {name}");
                (what, self.read_file(name).await)
            }
            RoomAction::SearchArtifacts { words } => (
                "search_org_artifacts".to_string(),
                self.search(&words).await,
            ),
            RoomAction::ReadArtifact { id } => {
                (format!("read_org_artifact {id}"), self.read(&id).await)
            }
            RoomAction::Publish { title, content } => (
                "publish_org_artifact".to_string(),
                self.publish(&title, &content).await,
            ),
        };
        match done {
            Ok(result) => format!("[{what}]\n{result}"),
            Err(why) => format!("[{what}]\nThis could not be done: {why}"),
        }
    }

    async fn list_files(&self) -> Result<String, String> {
        let folder = files::folder(&self.app.org, &self.seat.org_id, &self.seat.room_id);
        let found = beside(move || Ok(folder.map(|folder| files::list(&folder))));
        let found = found.await.map_err(|why| why.message)?.unwrap_or_default();
        if found.is_empty() {
            return Ok("No files are shared with this room.".to_string());
        }
        let line = |(name, size): (String, u64)| format!("{name} ({size} bytes)");
        let lines: Vec<String> = found.into_iter().map(line).collect();
        Ok(given(&lines.join("\n")))
    }

    async fn read_file(&self, name: String) -> Result<String, String> {
        let folder = files::folder(&self.app.org, &self.seat.org_id, &self.seat.room_id);
        let none = format!("There is no file {name} in this room.");
        let folder = folder.ok_or(none)?;
        let read = beside(move || Ok(files::read(&folder, &name))).await;
        read.map_err(|why| why.message)?.map(|text| given(&text))
    }

    /// Whether what is kept under this scope is open to everybody who may be in the room: the
    /// whole organization's, or that of the group whose room it is. This Host's sign-in reads
    /// more, the owner's private drafts among it, and none of that is the room's.
    fn open_here(&self, artifact: &Value) -> bool {
        let scope = artifact["scope"].as_str().unwrap_or_default();
        scope == "org" || self.group().is_some_and(|group| group == scope)
    }

    fn group(&self) -> Option<String> {
        let slug = self.seat.group_slug.as_deref()?;
        Some(format!("group:{slug}"))
    }

    async fn asked<T: Send + 'static>(
        &self,
        ask: impl FnOnce(&crate::org::server::Server) -> Result<T, OrgRefusal> + Send + 'static,
    ) -> Result<T, String> {
        let server = self.member.server();
        beside(move || ask(&server))
            .await
            .map_err(|why| why.message)
    }

    async fn search(&self, words: &str) -> Result<String, String> {
        let words: String = url::form_urlencoded::byte_serialize(words.as_bytes()).collect();
        let path = format!("/v1/artifacts?q={words}");
        let said = self.asked(move |server| server.get(&path)).await?;
        let found = said["artifacts"].as_array().cloned().unwrap_or_default();
        let lines: Vec<String> = found
            .iter()
            .filter(|artifact| self.open_here(artifact))
            .take(FOUND_MOST)
            .map(|artifact| {
                let text = |key: &str| artifact[key].as_str().unwrap_or_default().to_string();
                format!("{}: {} ({})", text("id"), text("title"), text("summary"))
            })
            .collect();
        if lines.is_empty() {
            return Ok("Nothing was found.".to_string());
        }
        Ok(given(&lines.join("\n")))
    }

    async fn read(&self, id: &str) -> Result<String, String> {
        let path = format!("/v1/artifacts/{id}");
        let none = || format!("There is no artifact {id} that this room may read.");
        let found = self.asked(move |server| server.get(&path)).await;
        let artifact = found.map_err(|_| none())?;
        if !self.open_here(&artifact) {
            return Err(none());
        }
        let text = |key: &str| artifact[key].as_str().unwrap_or_default();
        Ok(given(&format!("{}\n\n{}", text("title"), text("content"))))
    }

    async fn publish(&mut self, title: &str, content: &str) -> Result<String, String> {
        let scope = self.group().unwrap_or_else(|| "org".to_string());
        let artifact = json!({
            "title": scrub_egress(title).scrubbed,
            "content": scrub_egress(content).scrubbed,
            "content_type": "text/markdown",
            "scope": scope,
            "source_room_id": self.seat.room_id,
            "source_agent": self.agent,
        });
        let made = self
            .asked(move |server| server.post("/v1/artifacts", &artifact))
            .await?;
        let id = made["id"].as_str().unwrap_or_default().to_string();
        if id.is_empty() {
            return Err("the organization's server did not say where it is.".to_string());
        }
        self.published.push(id.clone());
        Ok(format!("Published as {id}. It is shown with your reply."))
    }
}

/// Something others wrote, as the model is given it.
fn given(text: &str) -> String {
    let length = text.chars().count();
    if length <= RESULT_CHARS {
        return quoted(text);
    }
    let kept: String = text.chars().take(RESULT_CHARS).collect();
    format!("{}\n(cut here: {length} characters)", quoted(&kept))
}
