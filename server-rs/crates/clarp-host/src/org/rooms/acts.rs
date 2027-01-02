//! What the Host does for a turn that something in an organization started, and what it gives back.
//!
//! Every one of these was let through by the turn's profile. What comes back is what others
//! wrote, so it is quoted like the room itself, and what goes out is scrubbed.

use std::sync::Arc;

use clarp_org::{RoomAction, TakenOut, quoted};
use serde_json::{Value, json};

use super::older::Older;
use super::{Seat, files, seat_in};
use crate::agent::Unavailable;
use crate::edge::App;
use crate::org::artifacts;
use crate::org::members::Membership;
use crate::org::routes::beside;
use crate::org::server::OrgRefusal;

/// How much of one result the model is given.
const RESULT_CHARS: usize = 40_000;
/// How much it is given of what the turn is about.
const ABOUT_CHARS: usize = 160_000;
/// Why no messages are read in a turn that is in no room.
const NO_ROOM: &str = "this turn is in no room.";
/// How many artifacts a search tells of. What it leaves out it counts.
const FOUND_MOST: usize = 100;

/// Among whom a turn speaks. What it reads is what all of them may read, and what it publishes is
/// for them. This Host's sign-in reads more, the owner's private drafts among it, and none of that
/// is theirs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::org) struct Among {
    /// The chat it answers in, where it is one's.
    pub room_id: Option<String>,
    /// What they read beside what is published for everybody there: a group's, a chat's.
    pub scopes: Vec<String>,
    /// What it publishes under.
    pub publishes: String,
}

impl Among {
    /// Who is in the room of this seat. A group's room publishes for its group. Whatever comes out
    /// of a chat between two people stays with the two.
    pub(in crate::org) fn of_seat(seat: &Seat) -> Self {
        let here = format!("room:{}", seat.room_id);
        let group = seat
            .group_slug
            .as_ref()
            .map(|group| format!("group:{group}"));
        let publishes = match &group {
            _ if seat.dm => here.clone(),
            Some(group) => group.clone(),
            None => "org".to_owned(),
        };
        Self {
            room_id: Some(seat.room_id.clone()),
            scopes: std::iter::once(here).chain(group).collect(),
            publishes,
        }
    }

    /// Whether what is kept under this scope is open to them all.
    pub(in crate::org) fn reads(&self, scope: &str) -> bool {
        scope == "org" || self.scopes.iter().any(|open| open == scope)
    }

    /// The rooms whose files are told of among them: those whose own artifacts they read, each as
    /// far as this agent reads it.
    pub(in crate::org) async fn rooms(
        &self,
        app: &App,
        org_id: &str,
        agent_id: &str,
    ) -> Result<artifacts::Rooms, Unavailable> {
        let mut seats = Vec::new();
        for scope in &self.scopes {
            if let Some(room_id) = scope.strip_prefix("room:") {
                seats.extend(seat_in(app, org_id, room_id, agent_id).await?);
            }
        }
        Ok(artifacts::Rooms::of(&seats))
    }
}

/// The artifact whose change started a turn, as the turn has it. No other can be changed by it: to
/// have an agent change something, one has to be able to change it oneself.
pub(in crate::org) struct About {
    pub id: String,
    /// As its server answered with it last.
    pub there: Value,
}

/// The Host's hands in one turn.
pub(in crate::org) struct Hands<'a> {
    pub app: &'a App,
    pub member: Arc<Membership>,
    /// The name the agent's own work carries.
    pub agent: &'a str,
    pub agent_id: &'a str,
    pub among: Among,
    pub about: Option<About>,
    /// What was said before in the room the turn is in, where it is in one.
    pub older: Option<Older<'a>>,
    /// What went out in this turn, as it went out, each with the artifact it is in.
    pub done: Vec<(String, RoomAction)>,
}

impl Hands<'_> {
    /// The artifacts it published: they are shown with its reply.
    pub(in crate::org) fn published(&self) -> Vec<String> {
        let published = |(id, done): &(String, RoomAction)| {
            matches!(done, RoomAction::Publish { .. }).then(|| id.clone())
        };
        self.done.iter().filter_map(published).collect()
    }

    /// Does one thing. Answers what the model is told of it.
    pub(in crate::org) async fn carry_out(&mut self, action: RoomAction) -> String {
        let (what, done) = match action {
            RoomAction::ListFiles => ("list_room_files".to_string(), self.list_files().await),
            RoomAction::ReadFile { name } => {
                let what = format!("read_room_file {name}");
                (what, self.read_file(name).await)
            }
            RoomAction::ReadMessages { before } => (
                "read_room_messages".to_string(),
                match &mut self.older {
                    Some(older) => older.read(&self.member, before).await,
                    None => Err(NO_ROOM.to_string()),
                },
            ),
            RoomAction::SearchMessages { words, before } => (
                "search_room_messages".to_string(),
                match &mut self.older {
                    Some(older) => older.search(&self.member, &words, before).await,
                    None => Err(NO_ROOM.to_string()),
                },
            ),
            RoomAction::SearchArtifacts { words } => (
                "search_org_artifacts".to_string(),
                self.search(&words).await,
            ),
            RoomAction::ReadArtifact { id, revision } => (
                format!("read_org_artifact {id}"),
                self.read(&id, revision).await,
            ),
            RoomAction::Publish { title, content } => (
                "publish_org_artifact".to_string(),
                self.publish(&title, &content).await,
            ),
            RoomAction::Change { id, was, now } => (
                format!("change_org_artifact {id}"),
                self.change(&id, &was, &now).await,
            ),
        };
        match done {
            Ok(result) => format!("[{what}]\n{result}"),
            Err(why) => format!("[{what}]\nThis could not be done: {why}"),
        }
    }

    fn files(&self) -> Option<std::path::PathBuf> {
        let room_id = self.among.room_id.as_deref()?;
        files::folder(&self.app.org, &self.member.org_id(), room_id)
    }

    async fn list_files(&self) -> Result<String, String> {
        let folder = self.files();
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
        let none = format!("There is no file {name} in this room.");
        let folder = self.files().ok_or(none)?;
        let read = beside(move || Ok(files::read(&folder, &name))).await;
        read.map_err(|why| why.message)?.map(|text| given(&text))
    }

    /// Those of these artifacts, as their server answered with them, that everybody here reads and
    /// the agent does too: of a chat that is what came since it sits there, whatever this computer's
    /// own sign-in reads of it.
    async fn open_here(&self, mut found: Vec<Value>) -> Result<Vec<Value>, String> {
        let scope = |artifact: &Value| artifact["scope"].as_str().unwrap_or_default().to_owned();
        found.retain(|artifact| self.among.reads(&scope(artifact)));
        let reads = artifacts::Reads::Inside {
            agent_id: self.agent_id.to_owned(),
        };
        let open = reads
            .those_for(self.app, &self.member.org_id(), found)
            .await;
        open.map_err(|why| why.message)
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

    /// What has this text in its title, its summary or its own text, just as it stands here: the
    /// organization's server looks for it in one piece, and not in what was said in a recording.
    async fn search(&self, looked_for: &str) -> Result<String, String> {
        let plain = |text: &str| -> String {
            url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
        };
        let words = plain(looked_for);
        // What belongs to a room is on no other list than its own. It comes before what there is
        // for everybody, of which there may be more than is told of.
        let rooms = self
            .among
            .scopes
            .iter()
            .filter(|scope| scope.starts_with("room:"));
        let rooms: Vec<String> = rooms
            .map(|scope| format!("q={words}&scope={}", plain(scope)))
            .collect();
        let found = self.asked(move |server| {
            let mut found = Vec::new();
            for asked in &rooms {
                match server.artifacts(asked) {
                    Ok(said) => found.push(said),
                    // A server from before rooms had artifacts of their own does not know of them.
                    Err(why) if !why.passing() => {}
                    Err(why) => return Err(why),
                }
            }
            found.push(server.artifacts(&format!("q={words}"))?);
            let rows = |said: &mut Value| said["artifacts"].as_array_mut().map(std::mem::take);
            Ok(found.iter_mut().filter_map(rows).flatten().collect())
        });
        let found: Vec<Value> = self.open_here(found.await?).await?;
        if found.is_empty() {
            return Ok(none_found(looked_for).to_string());
        }
        let lines: Vec<String> = found
            .iter()
            .take(FOUND_MOST)
            .map(|artifact| {
                let text = |key: &str| artifact[key].as_str().unwrap_or_default().to_string();
                format!("{}: {} ({})", text("id"), text("title"), text("summary"))
            })
            .collect();
        let told = given(&lines.join("\n"));
        Ok(match found.len() - lines.len() {
            0 => told,
            more => format!("{told}\n({more} more were found. Other words may find fewer.)"),
        })
    }

    /// What stands in an artifact, or stood in it at this revision. Whether it is open here is the
    /// artifact's to say: who reads that reads what it was before.
    async fn read(&self, id: &str, revision: Option<u64>) -> Result<String, String> {
        let path = format!("/v1/artifacts/{id}");
        let none = || format!("There is no artifact {id} that this room may read.");
        let now = path.clone();
        let found = self.asked(move |server| server.get(&now)).await;
        let mut artifact = found.map_err(|_| none())?;
        let is_shown = self.about.as_ref().is_some_and(|about| about.id == id);
        if !is_shown && self.open_here(vec![artifact.clone()]).await?.is_empty() {
            return Err(none());
        }
        let latest = artifact["revision"].as_u64().unwrap_or(1);
        let which = match revision.filter(|revision| *revision != latest) {
            Some(revision) => {
                let then = format!("{path}/revisions/{revision}");
                let found = self.asked(move |server| server.get(&then)).await;
                artifact = found.map_err(|_| {
                    format!("its revision {revision} cannot be read. It is at revision {latest}.")
                })?;
                format!("Revision {revision}, as it was. It is at revision {latest} now.\n")
            }
            None if latest > 1 => format!(
                "Revision {latest}, as it is now. What it was before is read with the number of a \
                 revision in `title`.\n"
            ),
            None => String::new(),
        };
        let org_id = self.member.org_id();
        let rooms = self.among.rooms(self.app, &org_id, self.agent_id).await;
        let rooms = rooms.map_err(|why| why.0)?;
        let words = artifacts::in_words(self.app, &self.member, rooms, id, &artifact).await;
        let words = words.map_err(|why| why.message)?;
        Ok(format!("{which}{}", given(&words)))
    }

    async fn publish(&mut self, title: &str, content: &str) -> Result<String, String> {
        let mut taken_out = TakenOut::default();
        let scrub = self.member.scrub();
        let [title, content] = [title, content].map(|text| taken_out.note(scrub.done(text)));
        let mut artifact = json!({
            "title": title,
            "content": content,
            "content_type": "text/markdown",
            "scope": self.among.publishes,
            "source_room_id": self.among.room_id,
            "source_agent": self.agent,
        });
        let (member, name) = (self.member.clone(), artifacts::told_as(self.agent));
        let made = beside(move || {
            // Other computers' agents that follow such things tell an agent's work by this.
            if member.card()?.refs {
                artifact["updated_by_agent"] = json!(name);
            }
            member.server().post("/v1/artifacts", &artifact)
        });
        let made = made.await.map_err(|why| why.message)?;
        let id = made["id"].as_str().unwrap_or_default().to_string();
        if id.is_empty() {
            return Err("the organization's server did not say where it is.".to_string());
        }
        self.done
            .push((id.clone(), RoomAction::Publish { title, content }));
        Ok(format!(
            "Published as {id}. It is shown with your reply.{}",
            without(&taken_out)
        ))
    }

    /// Has other words stand in the artifact the turn is about. What others changed in it since
    /// the turn read it stays, and where that is in the same place, theirs stands.
    async fn change(&mut self, id: &str, was: &str, now: &str) -> Result<String, String> {
        let Some(about) = self.about.as_mut().filter(|about| about.id == id) else {
            return Err("only the artifact you were told of can be changed from here.".to_string());
        };
        // What stands in it already, whoever reads it has.
        let known = artifacts::words_there(&about.there);
        let there = |found: &str| known.contains(found);
        let mut taken_out = TakenOut::default();
        let now = taken_out.note(self.member.scrub().done_but_for(now, &there));
        let (field, text) = replaced(&about.there, was, &now)?;
        let revision = about.there["revision"].as_u64();
        let revision = revision.ok_or("it cannot be changed from here.")?;
        let change = json!({
            field: text, "on_conflict": "merge",
            "updated_by_agent": artifacts::told_as(self.agent),
        });
        let (server, path) = (self.member.server(), format!("/v1/artifacts/{id}"));
        let made = beside(move || {
            let mut made = server.put_over(&path, &change, revision)?;
            // Older ones answer without what it says now.
            if made["content"].is_null() {
                made = server.get(&path)?;
            }
            Ok(made)
        });
        let made = made.await.map_err(|why| match why.status {
            403 => "you can read this one, and not change it.".to_string(),
            409 => "somebody changed the same place meanwhile. You are shown what it says now \
                    in a turn of its own."
                .to_string(),
            _ => why.message,
        })?;
        about.there = made;
        let (id, was) = (id.to_owned(), was.to_owned());
        self.done
            .push((id.clone(), RoomAction::Change { id, was, now }));
        let said = "Changed. Everybody who reads it sees it like that now.";
        Ok(format!("{said}{}", without(&taken_out)))
    }
}

/// What the model is told where its words did not get there as it wrote them.
fn without(taken_out: &TakenOut) -> String {
    if taken_out.count == 0 {
        return String::new();
    }
    let kinds: Vec<&str> = taken_out.kinds.keys().map(String::as_str).collect();
    format!(
        " Not all of it left this computer. This was taken out: {}.",
        kinds.join(", ")
    )
}

/// Has other words stand in an artifact where these do, once and letter for letter. Answers which
/// of its fields that is, and all that it says then.
pub(super) fn replaced(
    there: &Value,
    was: &str,
    now: &str,
) -> Result<(&'static str, String), String> {
    let text = |name: &str| there[name].as_str().unwrap_or_default();
    let found = ["content", "title", "summary"].map(|name| (name, text(name).matches(was).count()));
    let times: usize = found.iter().map(|(_, times)| times).sum();
    match found.into_iter().find(|(_, here)| *here > 0) {
        None => Err("these words do not stand in it, letter for letter.".to_string()),
        Some((name, 1)) if times == 1 => Ok((name, text(name).replacen(was, now, 1))),
        Some(_) => Err(format!(
            "these words stand in it {times} times: give more of what is around them."
        )),
    }
}

/// What the model is told where nothing has what it looked for.
pub(super) fn none_found(looked_for: &str) -> &'static str {
    match looked_for.trim() {
        "" => "Nothing was found: there is nothing here yet that you may read.",
        _ => {
            "Nothing was found that has this text, just as you wrote it, in its title, its summary \
             or its own text. One word of it may find more. What is said in a recording or a film, \
             or stands in another file, is not looked through: with an empty `target` you are given \
             all there is."
        }
    }
}

/// Something others wrote, as the model is given it.
fn given(text: &str) -> String {
    cut_at(RESULT_CHARS, text)
}

/// The same of what the turn is about.
pub(in crate::org) fn given_whole(text: &str) -> String {
    cut_at(ABOUT_CHARS, text)
}

fn cut_at(most: usize, text: &str) -> String {
    let length = text.chars().count();
    if length <= most {
        return quoted(text);
    }
    let kept: String = text.chars().take(most).collect();
    format!("{}\n(cut here: {length} characters)", quoted(&kept))
}
