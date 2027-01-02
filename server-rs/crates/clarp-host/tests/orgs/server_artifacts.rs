//! What the stand-in for an organization's server does with artifacts: their revisions, their files,
//! and what it tells of them (`artifact_refs`). What two changed at once it puts together by the
//! arithmetic a Host has.

use clarp_org::{Said, merge};

use super::sharing::Role;
use super::*;

/// An artifact, as the organization has it.
pub(super) struct Kept {
    /// Every revision whole, the oldest first.
    pub(super) revisions: Vec<Value>,
    pub(super) scope: String,
    pub(super) scope_role: Role,
    pub(super) members: BTreeMap<String, Role>,
    pub(super) sharing_revision: u64,
}

impl Kept {
    pub(super) fn now(&self) -> &Value {
        self.revisions.last().unwrap()
    }

    pub(super) fn owner(&self) -> &str {
        self.revisions[0]["owner_user_id"].as_str().unwrap()
    }

    pub(super) fn room(&self) -> Option<&str> {
        self.scope.strip_prefix("room:")
    }

    fn created_at(&self) -> i64 {
        self.revisions[0]["created_at"].as_i64().unwrap()
    }

    /// Whom it is shared with, in one word.
    pub(super) fn mode(&self) -> &'static str {
        match self.scope.split(':').next() {
            Some("room") => "room",
            Some("group") => "group",
            Some("org") => "org",
            _ if self.members.is_empty() => "private",
            _ => "members",
        }
    }
}

/// A file, and who brought it.
#[derive(Clone)]
pub(super) struct File {
    pub(super) kind: String,
    pub(super) bytes: Vec<u8>,
    by: String,
    /// The room it was brought to: nobody else opens it.
    pub(super) room: Option<String>,
    /// When it was.
    pub(super) at: i64,
}

/// How a file is answered that something is wrong with.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Broken {
    /// It ends before all of it came.
    CutOff,
    /// It is other bytes than the ones it is known by.
    Other,
    /// It says to be larger than anything the server takes.
    Endless,
}

/// What the organization's stream tells, and to whom.
#[derive(Clone)]
pub(super) struct OrgTold {
    pub(super) name: &'static str,
    pub(super) data: Value,
    to: To,
}

#[derive(Clone)]
pub(super) enum To {
    /// Whoever may read this artifact when it is told.
    Readers(String),
    These(BTreeSet<String>),
    /// One person alone, and the Host of theirs that asked them for something.
    Owner(String),
}

/// Who asks: a person, and whether by a Host of theirs.
#[derive(Clone, Copy)]
pub(super) struct By<'a> {
    pub(super) person: &'a str,
    pub(super) host: bool,
    /// What that Host is known by. `None`: it is the last one they signed in.
    pub(super) host_id: Option<&'a str>,
}

impl<'a> By<'a> {
    pub(super) fn of(person: &'a str, host: bool) -> Self {
        Self {
            person,
            host,
            host_id: None,
        }
    }
}

fn conflict(now: u64, places: &[&str]) -> Refused {
    let Refused(status, mut why) = refused(409, "revision_conflict");
    why["current_revision"] = json!(now);
    if !places.is_empty() {
        why["conflicts"] = json!(places);
    }
    Refused(status, why)
}

/// Everything an artifact says, and nothing of when and by whom.
const SAYS: [&str; 8] = [
    "artifact_kind",
    "title",
    "summary",
    "version_label",
    "content_type",
    "content",
    "media_id",
    "payload",
];

/// What the history tells of a revision.
const OF_A_REVISION: [&str; 11] = [
    "revision",
    "version_label",
    "title",
    "summary",
    "sha256",
    "media_id",
    "updated_at",
    "updated_by",
    "updated_by_name",
    "updated_by_agent",
    "restored_from",
];

fn alike(one: &Value, other: &Value) -> bool {
    SAYS.iter().all(|name| one[name] == other[name])
}

/// The files a text or a field names, by the names the organization gives them.
fn named_files(value: &Value) -> BTreeSet<String> {
    let text = value.to_string();
    let after = text.split("/v1/media/").skip(1);
    let plain = |ch: &char| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-');
    after
        .map(|rest| rest.chars().take_while(plain).collect::<String>())
        .chain(value["media_id"].as_str().map(str::to_owned))
        .filter(|id| !id.is_empty())
        .collect()
}

impl State {
    pub(super) fn role(&self, person: &str, kept: &Kept) -> Option<Role> {
        let who = &self.people[person];
        if kept.owner() == person {
            return Some(Role::Owner);
        }
        if let Some(room) = kept.room() {
            return self.enters(person, room).ok().map(|_| Role::Edit);
        }
        let admin = matches!(who.role.as_str(), "owner" | "admin");
        let in_scope = match kept.scope.split_once(':') {
            Some(("group", group)) => admin || who.groups.iter().any(|known| known == group),
            _ => kept.scope == "org" && who.role != "guest",
        };
        let by_scope = in_scope.then_some(kept.scope_role);
        by_scope.max(kept.members.get(person).copied())
    }

    /// An artifact that may be read by whoever asks, and what they may do with it. What belongs
    /// to a chat between two people a Host reads as the agent of its that sits there.
    pub(super) fn readable(&self, by: By<'_>, id: &str) -> Result<(&Kept, Role), Refused> {
        let found = self.artifacts.get(id);
        let found = found.ok_or_else(|| refused(404, "artifact_not_found"))?;
        // The room is asked first, whatever the artifact says of itself.
        let since = found.room().map(|room| self.since(by, room)).transpose()?;
        if since.is_some_and(|since| found.created_at() < since.ms) {
            return Err(refused(403, "forbidden"));
        }
        let role = self
            .role(by.person, found)
            .ok_or_else(|| refused(403, "forbidden"))?;
        Ok((found, role))
    }

    pub(super) fn readers(&self, id: &str) -> BTreeMap<String, Role> {
        let Some(kept) = self.artifacts.get(id) else {
            return BTreeMap::new();
        };
        let people = self.people.keys();
        people
            .filter_map(|person| Some((person.clone(), self.role(person, kept)?)))
            .collect()
    }

    /// A file that whoever asks has brought, or that an artifact shows which they may read.
    fn file(&self, by: By<'_>, media_id: &str) -> Result<&File, Refused> {
        let file = self.media.get(media_id);
        let file = file.ok_or_else(|| refused(404, "media_not_found"))?;
        if let Some(room) = &file.room {
            let there = self.since(by, room).ok();
            return there
                .filter(|since| file.at >= since.ms)
                .map(|_| file)
                .ok_or_else(|| refused(403, "media_forbidden"));
        }
        let shown = |(id, kept): (&String, &Kept)| {
            let mut all = kept.revisions.iter();
            self.readable(by, id).is_ok()
                && all.any(|revision| named_files(revision).contains(media_id))
        };
        if file.by == by.person || self.artifacts.iter().any(shown) {
            Ok(file)
        } else {
            // To others it is as if there were none.
            Err(refused(404, "media_not_found"))
        }
    }

    /// The fields of `asked`, as they are taken into an artifact with this scope.
    fn taken(&self, by: By<'_>, asked: &Value, scope: &str) -> Result<Map<String, Value>, Refused> {
        let mut fields = Map::new();
        let known: &[&str] = if self.before_refs {
            &["title", "summary", "content_type", "content", "media_id"]
        } else {
            &SAYS
        };
        for name in known {
            if let Some(value) = asked.get(*name) {
                fields.insert((*name).to_owned(), value.clone());
            }
        }
        if self.before_refs {
            return Ok(fields);
        }
        let long = |name: &str, most: usize| {
            let text = asked[name].as_str();
            text.is_some_and(|text| text.chars().count() > most)
        };
        if long("artifact_kind", 64) || asked["artifact_kind"] == "call_transcript" {
            return Err(refused(400, "invalid_artifact_kind"));
        }
        if long("version_label", 40) {
            return Err(refused(400, "invalid_version_label"));
        }
        if asked["payload"].to_string().len() > 1024 * 1024 {
            return Err(refused(413, "payload_too_large"));
        }
        if !asked["updated_by_agent"].is_null() && !by.host || long("updated_by_agent", 80) {
            return Err(refused(400, "agent_name_not_allowed"));
        }
        // A text may name whatever it likes: that opens it to nobody, and it is not looked at.
        let own = asked["media_id"].as_str().map(str::to_owned);
        let shown = named_files(&asked["payload"]);
        for (media_id, is_own) in own
            .into_iter()
            .map(|id| (id, true))
            .chain(shown.into_iter().map(|id| (id, false)))
        {
            let file = match self.file(by, &media_id) {
                Err(why) if is_own => return Err(why),
                file => file.map_err(|_| refused(400, "media_not_readable"))?,
            };
            let of_room = file.room.as_ref();
            if of_room.is_some_and(|room| scope != format!("room:{room}")) {
                return Err(refused(400, "dm_scope_required"));
            }
        }
        // One without a label has none, however that was said.
        if fields
            .get("version_label")
            .is_some_and(|label| *label == "")
        {
            fields.insert("version_label".to_owned(), Value::Null);
        }
        Ok(fields)
    }

    /// What is told of an artifact to this person, with what is counted of it.
    pub(super) fn described(&self, person: &str, mut artifact: Value) -> Value {
        let file = artifact["media_id"]
            .as_str()
            .and_then(|id| self.media.get(id));
        let content = artifact["content"].as_str().unwrap_or_default();
        artifact["sha256"] = match file {
            Some(file) if content.is_empty() => json!(clarp_org::sha256_hex(&file.bytes)),
            _ => json!(clarp_org::sha256_hex(content.as_bytes())),
        };
        if self.before_refs {
            for name in [
                "artifact_kind",
                "version_label",
                "payload",
                "updated_by_agent",
                "copied_from",
            ] {
                artifact.as_object_mut().unwrap().remove(name);
            }
            return artifact;
        }
        // That it is from a chat everybody is told, and where in it that was those of the chat.
        let from = artifact["copied_from"]["room_id"].as_str();
        if from.is_some_and(|room| !self.rooms[room].members.contains(person)) {
            for name in ["room_id", "artifact_id", "revision"] {
                artifact["copied_from"][name] = Value::Null;
            }
        }
        artifact["size_bytes"] = json!(file.map(|file| file.bytes.len()));
        let kept = &self.artifacts[artifact["id"].as_str().unwrap()];
        let mut sharing = self.shown_sharing(person, kept);
        artifact["members"] = sharing["members"].take();
        artifact["sharing"] = json!({});
        for name in [
            "mode",
            "shared_count",
            "scope_role",
            "sharing_revision",
            "can_manage",
            "my_role",
        ] {
            artifact["sharing"][name] = sharing[name].take();
        }
        artifact
    }

    /// The same without its content, as it stands in a list.
    pub(super) fn row(&self, person: &str, artifact: &Value) -> Value {
        let mut row = self.described(person, artifact.clone());
        row.as_object_mut().unwrap().remove("content");
        row
    }

    /// A revision, as it stands in the history.
    pub(super) fn revision_row(&self, person: &str, artifact: &Value) -> Value {
        let mut row = self.row(person, artifact);
        let told: &[&str] = if self.before_refs {
            &["revision", "sha256", "updated_at", "updated_by", "summary"]
        } else {
            &OF_A_REVISION
        };
        row.as_object_mut()
            .unwrap()
            .retain(|name, _| told.contains(&name.as_str()));
        row
    }

    pub(super) fn tells(&mut self, name: &'static str, data: Value, to: To) {
        self.told.push(OrgTold { name, data, to });
    }

    /// Whether whoever listens is told this now.
    pub(super) fn hears(&self, by: By<'_>, told: &OrgTold) -> bool {
        let there = told.data["room_id"]
            .as_str()
            .filter(|room| self.rooms.contains_key(*room));
        let message = told.data["seq"].as_u64().unwrap_or(u64::MAX);
        match &told.to {
            To::These(people) => {
                let since = there.map(|room| self.since(by, room));
                people.contains(by.person)
                    && since.is_none_or(|since| since.is_ok_and(|since| message > since.seq))
            }
            To::Readers(id) => self.readable(by, id).is_ok(),
            To::Owner(person) => by.person == person,
        }
    }

    fn told_of(&mut self, name: &'static str, id: &str) {
        let kept = &self.artifacts[id];
        let now = kept.now();
        let open = kept.room().is_none();
        let shown = |name: &str| if open { now[name].clone() } else { Value::Null };
        let mut data = json!({
            "artifact_id": id, "org_id": self.org_id, "revision": now["revision"],
            "updated_at": now["updated_at"], "updated_by": now["updated_by"],
            "title": shown("title"), "content_type": shown("content_type"),
            "media_id": shown("media_id"), "source_room_id": now["source_room_id"],
        });
        if !self.before_refs {
            data["updated_by_agent"] = now["updated_by_agent"].clone();
            data["restored_from"] = now["restored_from"].clone();
            data["artifact_kind"] = shown("artifact_kind");
            data["version_label"] = shown("version_label");
            let counted = self.described(kept.owner(), now.clone());
            data["sha256"] = if open {
                counted["sha256"].clone()
            } else {
                Value::Null
            };
        }
        let room = now["source_room_id"].as_str().map(str::to_owned);
        self.tells(name, data.clone(), To::Readers(id.to_owned()));
        // Those who follow the room it was made in are told of a change there too.
        if let Some(room) = room.filter(|_| name == "artifact_updated") {
            let last = self.messages(&room, 0);
            let last = last.last().and_then(|message| message["seq"].as_u64());
            self.log.push(Told {
                room,
                name: "artifact_updated",
                id: last.unwrap_or(0),
                data,
            });
        }
    }

    /// The name that a computer gives this, where the server takes one. What a Host sends has names
    /// of its own, apart from its owner's.
    fn name_of(&self, by: By<'_>, asked: &Value) -> Option<(String, bool, String)> {
        let name = asked["client_artifact_id"].as_str();
        let name = name.filter(|_| !self.before_names)?;
        Some((by.person.to_owned(), by.host, name.to_owned()))
    }

    /// What was made of this name before, as it is now.
    pub(super) fn named(&self, by: By<'_>, asked: &Value) -> Result<Option<Value>, Refused> {
        let name = self.name_of(by, asked);
        let Some(id) = name.and_then(|name| self.artifact_names.get(&name)) else {
            return Ok(None);
        };
        let gone = || refused(404, "artifact_not_found");
        let now = self.artifacts.get(id).ok_or_else(gone)?.now().clone();
        Ok(Some(self.described(by.person, now)))
    }

    pub(super) fn names(&mut self, by: By<'_>, asked: &Value, made: &Value) {
        if let Some(name) = self.name_of(by, asked) {
            let id = made["id"].as_str().unwrap().to_owned();
            self.artifact_names.insert(name, id);
        }
    }

    pub(super) fn publish(&mut self, by: By<'_>, asked: &Value) -> Result<Value, Refused> {
        let scope = asked["scope"].as_str().unwrap_or("private").to_owned();
        let mut fields = self.taken(by, asked, &scope)?;
        let media = asked["media_id"].as_str();
        if media.is_none() && !asked["content"].is_string() {
            return Err(refused(400, "missing_content"));
        }
        let file = media.map(|id| self.file(by, id)).transpose()?;
        if let Some(room) = scope.strip_prefix("room:") {
            self.enters_as(by, room)?;
        }
        // What was made between two people stays with the two.
        let from = asked["source_room_id"].as_str();
        let of_two =
            from.filter(|room| self.rooms.get(*room).is_some_and(|room| room.kind == "dm"));
        if of_two.is_some_and(|room| scope != format!("room:{room}")) {
            return Err(refused(400, "dm_scope_required"));
        }
        let members = match self.before_refs {
            true => BTreeMap::new(),
            false => self.asked_members(&asked["members"], by.person)?,
        };
        let content = asked["content"].as_str().unwrap_or_default().to_owned();
        let kind = file
            .filter(|_| content.is_empty())
            .map(|file| file.kind.clone());
        fields
            .entry("content_type")
            .or_insert_with(|| json!(kind.unwrap_or_else(|| "text/markdown".to_owned())));
        let id = random("art_");
        let mut artifact = json!({
            "id": id, "artifact_id": id, "org_id": self.org_id, "scope": scope, "summary": "",
            "content": content, "media_id": null, "artifact_kind": null, "version_label": null,
            "payload": null, "revision": 1, "owner_user_id": by.person,
            "source_room_id": asked["source_room_id"], "source_agent": asked["source_agent"],
            "created_at": now_ms(), "created_by": by.person, "updated_at": now_ms(),
            "updated_by": by.person, "updated_by_name": self.people[by.person].name,
            "updated_by_agent": asked["updated_by_agent"], "restored_from": null,
            "copied_from": null,
        });
        artifact.as_object_mut().unwrap().extend(fields);
        let role = Role::named(asked["scope_role"].as_str().unwrap_or_default());
        let kept = Kept {
            revisions: vec![artifact.clone()],
            scope,
            scope_role: role.unwrap_or(Role::Edit),
            members,
            sharing_revision: 1,
        };
        self.artifacts.insert(id.clone(), kept);
        self.told_of("artifact_created", &id);
        Ok(self.described(by.person, artifact))
    }

    /// Changes an artifact on top of the revision that was seen: `If-Match`, or
    /// `expected_revision`.
    pub(super) fn revise(
        &mut self,
        by: By<'_>,
        id: &str,
        change: &Value,
        seen: Option<u64>,
    ) -> Result<Value, Refused> {
        let (kept, role) = self.readable(by, id)?;
        if kept.now()["artifact_kind"] == "call_transcript" {
            return Err(refused(403, "transcript_fixed"));
        }
        // Whoever may read it and no more is refused with the word for those who may not even that.
        if role < Role::Edit {
            return Err(refused(403, "forbidden"));
        }
        let fields = self.taken(by, change, &kept.scope)?;
        if fields.is_empty() {
            return Err(refused(400, "empty_update"));
        }
        let of_content = ["content", "media_id", "payload"]
            .iter()
            .any(|name| fields.contains_key(*name));
        let kind = fields
            .get("artifact_kind")
            .filter(|kind| **kind != kept.now()["artifact_kind"]);
        if kind.is_some() && !of_content {
            return Err(refused(400, "invalid_artifact_kind"));
        }
        let seen = seen.or(change["expected_revision"].as_u64());
        let seen = seen.ok_or_else(|| refused(428, "revision_required"))?;
        let kept = &self.artifacts[id];
        let current = kept.now().clone();
        let now = current["revision"].as_u64().unwrap();
        let base = kept.revisions.iter().find(|one| one["revision"] == seen);
        let base = base.ok_or_else(|| conflict(now, &[]))?.clone();
        let mut next = base.clone();
        next.as_object_mut().unwrap().extend(fields);
        let mut more = Map::new();
        if seen != now {
            if self.before_refs || change["on_conflict"] != "merge" {
                return Err(conflict(now, &[]));
            }
            (next, more) = merged(&base, &next, &current)?;
        }
        let made = self.next_revision(by, id, &next, change, Value::Null);
        let mut answer = self.described(by.person, made);
        answer.as_object_mut().unwrap().extend(more);
        Ok(answer)
    }

    /// Writes down what an artifact says now, as its next revision.
    fn next_revision(
        &mut self,
        by: By<'_>,
        id: &str,
        says: &Value,
        asked: &Value,
        restored_from: Value,
    ) -> Value {
        let name = self.people[by.person].name.clone();
        let kept = self.artifacts.get_mut(id).unwrap();
        let mut next = kept.now().clone();
        for name in SAYS {
            next[name] = says[name].clone();
        }
        next["revision"] = json!(next["revision"].as_u64().unwrap() + 1);
        next["updated_at"] = json!(now_ms());
        next["updated_by"] = json!(by.person);
        next["updated_by_name"] = json!(name);
        next["updated_by_agent"] = asked["updated_by_agent"].clone();
        next["restored_from"] = restored_from;
        kept.revisions.push(next.clone());
        self.told_of("artifact_updated", id);
        next
    }

    pub(super) fn restore(
        &mut self,
        by: By<'_>,
        id: &str,
        asked: &Value,
    ) -> Result<Value, Refused> {
        let (kept, role) = self.readable(by, id)?;
        if kept.now()["artifact_kind"] == "call_transcript" {
            return Err(refused(403, "transcript_fixed"));
        }
        if role < Role::Edit {
            return Err(refused(403, "forbidden"));
        }
        if !asked["updated_by_agent"].is_null() && !by.host {
            return Err(refused(400, "agent_name_not_allowed"));
        }
        let current = kept.now().clone();
        let now = current["revision"].as_u64().unwrap();
        let expected = asked["expected_revision"].as_u64();
        if expected.ok_or_else(|| refused(428, "revision_required"))? != now {
            return Err(conflict(now, &[]));
        }
        let mut all = kept.revisions.iter();
        let then = all.find(|one| one["revision"] == asked["revision"]);
        let then = then
            .ok_or_else(|| refused(404, "revision_not_found"))?
            .clone();
        if alike(&then, &current) {
            return Ok(self.described(by.person, current));
        }
        let made = self.next_revision(by, id, &then, asked, asked["revision"].clone());
        Ok(self.described(by.person, made))
    }

    pub(super) fn removes(&mut self, by: By<'_>, id: &str) -> Result<Value, Refused> {
        let person = by.person;
        if self.gone.get(id).is_some_and(|owner| owner == person) {
            return Ok(json!({ "ok": true, "artifact_id": id }));
        }
        let (kept, role) = self.readable(by, id)?;
        if role != Role::Owner {
            return Err(refused(403, "not_artifact_owner"));
        }
        if kept.now()["artifact_kind"] == "call_transcript" {
            return Err(refused(403, "transcript_fixed"));
        }
        let readers: BTreeSet<String> = self.readers(id).into_keys().collect();
        let gone = self.artifacts.remove(id).unwrap();
        let of = |kept: &Kept| {
            kept.revisions
                .iter()
                .flat_map(named_files)
                .collect::<BTreeSet<_>>()
        };
        let still: BTreeSet<String> = self.artifacts.values().flat_map(of).collect();
        for media_id in of(&gone).difference(&still) {
            self.media.remove(media_id);
        }
        self.gone.insert(id.to_owned(), person.to_owned());
        let data = json!({
            "org_id": self.org_id, "room_id": null, "artifact_id": id, "deleted_by": person,
            "ts_ms": now_ms(),
        });
        self.tells("artifact_deleted", data, To::These(readers));
        Ok(json!({ "ok": true, "artifact_id": id }))
    }

    // ---- files -------------------------------------------------------------------------------------

    /// Keeps a file. The same bytes of the same type are the same file, but for one that is brought
    /// to a room: that is always one of its own.
    pub(super) fn brought(
        &mut self,
        person: &str,
        kind: &str,
        bytes: &[u8],
        room: Option<&str>,
    ) -> Value {
        let mut all = self.media.iter().filter(|_| room.is_none());
        let known =
            all.find(|(_, file)| file.room.is_none() && file.kind == kind && file.bytes == bytes);
        let id = known.map_or_else(|| random("med_"), |(id, _)| id.clone());
        self.media.entry(id.clone()).or_insert_with(|| File {
            kind: kind.to_owned(),
            bytes: bytes.to_vec(),
            by: person.to_owned(),
            room: room.map(str::to_owned),
            at: now_ms(),
        });
        let mut said = json!({
            "media_id": id, "size_bytes": bytes.len(), "content_type": kind,
            "sha256": clarp_org::sha256_hex(bytes),
        });
        if let Some(room) = room {
            said["room_id"] = json!(room);
        }
        said
    }

    pub(super) fn opened_file(
        &self,
        by: By<'_>,
        media_id: &str,
    ) -> Result<(File, Option<Broken>), Refused> {
        let file = self.file(by, media_id)?.clone();
        Ok((file, self.broken.get(media_id).copied()))
    }

    // ---- calls -------------------------------------------------------------------------------------

    /// What was said in a call, as an artifact of its room's.
    pub(super) fn transcript_of(&mut self, room_id: &str, by: &str, text: &str) -> String {
        let id = random("art_");
        let artifact = json!({
            "id": id, "artifact_id": id, "org_id": self.org_id, "scope": format!("room:{room_id}"),
            "title": "Call", "summary": "", "content": text, "content_type": "text/markdown",
            "media_id": null, "artifact_kind": "call_transcript", "version_label": null,
            "payload": null, "revision": 1, "owner_user_id": by, "source_room_id": room_id,
            "source_agent": null, "created_at": now_ms(), "created_by": by,
            "updated_at": now_ms(), "updated_by": by, "updated_by_name": self.people[by].name,
            "updated_by_agent": null, "restored_from": null, "copied_from": null,
        });
        let kept = Kept {
            revisions: vec![artifact],
            scope: format!("room:{room_id}"),
            scope_role: Role::View,
            members: BTreeMap::new(),
            sharing_revision: 1,
        };
        self.artifacts.insert(id.clone(), kept);
        self.told_of("artifact_created", &id);
        id
    }
}

/// What two made of the same revision, put together, and what is said of that beside it.
fn merged(
    base: &Value,
    one: &Value,
    other: &Value,
) -> Result<(Value, Map<String, Value>), Refused> {
    let said = |of: &Value| Said::from_wire(of).unwrap().said;
    let (was, mine, theirs) = (said(base), said(one), said(other));
    let now = other["revision"].as_u64().unwrap();
    let there = Said::merged(&was, &mine, &theirs);
    // The words for whoever does not know a kind are a text to it as any other.
    let words = |of: &Value| of["content"].as_str().unwrap_or_default().to_owned();
    let in_words = [&was, &mine, &theirs]
        .iter()
        .all(|said| said.text.is_none() && said.files().is_empty());
    if there.is_ok() && in_words && merge::lines(&words(base), &words(one), &words(other)).is_none()
    {
        return Err(conflict(now, &["content"]));
    }
    let there = there.map_err(|places| conflict(now, &places))?;
    let mut next = other.clone();
    next.as_object_mut().unwrap().extend(there.to_wire());
    if one["artifact_kind"].is_null() && other["artifact_kind"].is_null() {
        next["artifact_kind"] = Value::Null;
        next["payload"] = other["payload"].clone();
    }
    // A text that is too long to be sent as one lies in a file, and is one whole like any file.
    let in_file = |of: &Value| of["content"] == "" && !of["media_id"].is_null();
    if [base, one, other].into_iter().any(in_file) {
        let changed = ["content", "media_id"]
            .iter()
            .any(|name| one[name] != base[name]);
        let stands = if changed { one } else { other };
        for name in ["content", "content_type", "media_id"] {
            next[name] = stands[name].clone();
        }
    }
    let of_all = [base, one, other];
    let is_text = |of: &Value| {
        let kind = of["content_type"].as_str().unwrap_or_default();
        kind.starts_with("text/") && (of["content"] != "" || of["media_id"].is_null())
    };
    let texts = of_all.into_iter().all(is_text);
    let whole = |of: &Value| {
        let is = (!texts).then(|| json!([of["artifact_kind"], of["content_type"], of["content"]]));
        json!([of["media_id"], of["payload"], is])
    };
    let has_files =
        |of: &Value| !of["media_id"].is_null() || !named_files(&of["payload"]).is_empty();
    let [was, mine, theirs] = of_all.map(whole);
    let replaced =
        of_all.into_iter().any(has_files) && mine != was && theirs != was && mine != theirs;
    let mut more = Map::new();
    if replaced {
        more.insert("replaced_revision".to_owned(), json!(now));
    } else {
        more.insert("merged_from".to_owned(), json!([base["revision"], now]));
    }
    Ok((next, more))
}

// ---- in the hands of a test ----------------------------------------------------------------------

impl OrgServer {
    pub fn artifact(&self, id: &str) -> Option<Value> {
        let state = self.state();
        let kept = state.artifacts.get(id)?;
        Some(state.described(kept.owner(), kept.now().clone()))
    }

    pub fn artifacts(&self) -> Vec<Value> {
        let state = self.state();
        let all = state.artifacts.values();
        all.map(|kept| state.described(kept.owner(), kept.now().clone()))
            .collect()
    }

    /// Every revision of an artifact whole, the oldest first.
    pub fn revisions(&self, id: &str) -> Vec<Value> {
        let state = self.state();
        state.artifacts[id].revisions.clone()
    }

    /// Has somebody publish something.
    pub fn publish(&self, person: &str, scope: &str, title: &str, content: &str) -> String {
        let made = json!({ "title": title, "content": content, "scope": scope });
        let made = self.publishes(person, made);
        made["id"].as_str().unwrap().to_owned()
    }

    /// The same with every field an artifact can have. Where it names an agent, that one's Host
    /// publishes it.
    pub fn publishes(&self, person: &str, made: Value) -> Value {
        let host = !made["updated_by_agent"].is_null();
        let made = self.state().publish(By::of(person, host), &made);
        self.told();
        made.unwrap_or_else(|why| panic!("{}", why.1))
    }

    /// Has one of the two of a chat share a copy of what is in it with everybody, from their app.
    pub fn copies(&self, person: &str, id: &str) -> String {
        let mut state = self.state();
        let (room, there) = {
            let kept = &state.artifacts[id];
            (kept.room().unwrap().to_owned(), kept.now().clone())
        };
        let copy = json!({ "title": there["title"], "content": there["content"], "scope": "org" });
        let by = By::of(person, false);
        let copy = state
            .publish(by, &copy)
            .unwrap_or_else(|why| panic!("{}", why.1));
        let from = json!({
            "kind": "dm", "user_ids": state.rooms[&room].members, "by_user_id": person,
            "by_agent": null, "ts_ms": copy["created_at"], "changed": false, "room_id": room,
            "artifact_id": id, "revision": there["revision"],
        });
        let copy = copy["id"].as_str().unwrap().to_owned();
        state.artifacts.get_mut(&copy).unwrap().revisions[0]["copied_from"] = from;
        drop(state);
        self.told();
        copy
    }

    /// From where its stream was asked for, each time.
    pub fn listened(&self) -> Vec<Option<u64>> {
        self.state().listened.clone()
    }

    /// How much its stream has told so far.
    pub fn told_so_far(&self) -> u64 {
        self.state().told.len() as u64
    }

    /// Has somebody there change an artifact, on top of the revision it has.
    pub fn revise(&self, person: &str, id: &str, content: &str) {
        self.changes(person, id, json!({ "content": content }));
    }

    /// The same with every field an artifact can have.
    pub fn changes(&self, person: &str, id: &str, change: Value) -> Value {
        let done = {
            let mut state = self.state();
            let now = state.artifacts[id].now()["revision"].as_u64();
            let host = !change["updated_by_agent"].is_null();
            state.revise(By::of(person, host), id, &change, now)
        };
        self.told();
        done.unwrap_or_else(|why| panic!("{}", why.1))
    }

    /// Has it not know any more who made the versions of an artifact.
    pub fn forgets_who_made(&self, id: &str) {
        let mut state = self.state();
        for one in &mut state.artifacts.get_mut(id).unwrap().revisions {
            one["updated_by"] = Value::Null;
        }
    }

    /// Has an artifact be gone.
    pub fn removes(&self, person: &str, id: &str) {
        let done = self.state().removes(By::of(person, false), id);
        self.told();
        done.unwrap_or_else(|why| panic!("{}", why.1));
    }

    /// Has somebody bring a file, and answers what it is called there.
    pub fn brings(&self, person: &str, kind: &str, bytes: &[u8]) -> String {
        let made = self.state().brought(person, kind, bytes, None);
        made["media_id"].as_str().unwrap().to_owned()
    }

    /// Has somebody bring a file to a room.
    pub fn brings_to(&self, person: &str, kind: &str, bytes: &[u8], room: &str) -> String {
        let made = self.state().brought(person, kind, bytes, Some(room));
        made["media_id"].as_str().unwrap().to_owned()
    }

    /// The room a file was brought to, where it was brought to one.
    pub fn room_of(&self, media_id: &str) -> Option<String> {
        self.state().media[media_id].room.clone()
    }

    pub fn files(&self) -> Vec<(String, Vec<u8>)> {
        let state = self.state();
        let all = state.media.values();
        all.map(|file| (file.kind.clone(), file.bytes.clone()))
            .collect()
    }

    /// The bytes of a file by its name there.
    pub fn file(&self, media_id: &str) -> Vec<u8> {
        self.state().media[media_id].bytes.clone()
    }

    /// Has the answer with this file go wrong, or be right again.
    pub fn breaks(&self, media_id: &str, broken: Option<Broken>) {
        let mut state = self.state();
        match broken {
            Some(broken) => state.broken.insert(media_id.to_owned(), broken),
            None => state.broken.remove(media_id),
        };
    }

    /// Has a page of a list end after so many rows, whatever is asked for.
    pub fn pages_of(&self, rows: usize) {
        self.state().page_most = rows;
    }

    /// Has it tell of no version of an artifact before this one, only that there are some.
    pub fn tells_versions_from(&self, revision: u64) {
        self.state().versions_from = revision;
    }

    /// Has it be a server from before a list could be read in parts, or one of after that.
    pub fn before_pages(&self, is: bool) {
        self.state().before_pages = is;
    }

    /// Has it be a server from before a computer gave what it sends a name.
    pub fn before_names(&self) {
        self.state().before_names = true;
    }

    /// Has it be a server from before artifacts were shared by reference.
    pub fn before_refs(&self) {
        self.before_names();
        self.state().before_refs = true;
    }
}
