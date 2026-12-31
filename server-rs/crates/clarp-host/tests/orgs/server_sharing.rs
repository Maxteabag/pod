//! Who may read an artifact at the stand-in for an organization's server, and who says so.

use super::artifacts::{By, Kept, To};
use super::*;

/// What somebody may do with an artifact.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Role {
    View,
    Edit,
    Owner,
}

impl Role {
    pub(super) fn named(name: &str) -> Option<Self> {
        match name {
            "view" => Some(Self::View),
            "edit" => Some(Self::Edit),
            _ => None,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Edit => "edit",
            Self::Owner => "owner",
        }
    }
}

impl State {
    pub(super) fn asked_members(
        &self,
        asked: &Value,
        owner: &str,
    ) -> Result<BTreeMap<String, Role>, Refused> {
        let mut members = BTreeMap::new();
        for one in asked.as_array().into_iter().flatten() {
            let id = one["user_id"].as_str().unwrap_or_default();
            let person = self.people.get(id);
            let person = person.ok_or_else(|| refused(400, "unknown_member"))?;
            let role = Role::named(one["role"].as_str().unwrap_or("view"));
            let role = role.ok_or_else(|| refused(400, "invalid_role"))?;
            if person.role == "guest" && role > Role::View {
                return Err(refused(400, "guest_view_only"));
            }
            if id != owner {
                members.insert(id.to_owned(), role);
            }
        }
        Ok(members)
    }

    pub(super) fn sharing(&self, by: By<'_>, id: &str) -> Result<Value, Refused> {
        let (kept, _) = self.readable(by, id)?;
        Ok(self.shown_sharing(by.person, kept))
    }

    /// Who can read it, as this person is told: its owner of everybody, and anybody else of
    /// themselves.
    pub(super) fn shown_sharing(&self, person: &str, kept: &Kept) -> Value {
        let role = self.role(person, kept);
        let owns = role == Some(Role::Owner);
        let member = |(user_id, role): (&String, &Role)| {
            json!({
                "user_id": user_id, "display_name": self.people[user_id].name, "role": role.name(),
            })
        };
        let all = kept.members.iter();
        let members: Vec<Value> = all
            .filter(|(user_id, _)| owns || user_id.as_str() == person)
            .map(member)
            .collect();
        json!({
            "artifact_id": kept.now()["id"], "owner_user_id": kept.owner(), "scope": kept.scope,
            "scope_role": kept.scope_role.name(), "members": members,
            "sharing_revision": kept.sharing_revision, "can_manage": owns,
            "my_role": role.map(Role::name), "mode": kept.mode(),
            "shared_count": owns.then_some(kept.members.len()),
        })
    }

    /// Whoever sends the other one of a chat an artifact of theirs shows it to them.
    pub(super) fn shown_by_message(
        &mut self,
        by: By<'_>,
        room_id: &str,
        said: &Value,
    ) -> Result<(), Refused> {
        if self.before_chats || self.rooms[room_id].kind != "dm" {
            return Ok(());
        }
        let named: Vec<String> =
            serde_json::from_value(said["artifacts"].clone()).unwrap_or_default();
        for id in &named {
            self.readable(by, id)
                .map_err(|_| refused(400, "artifact_not_readable"))?;
        }
        if self.before_refs {
            return Ok(());
        }
        let other = self.rooms[room_id]
            .members
            .iter()
            .find(|member| *member != by.person)
            .cloned();
        for id in named {
            let kept = &self.artifacts[&id];
            let other = other.clone().filter(|other| {
                kept.owner() == by.person
                    && kept.room().is_none()
                    && self.role(other, kept).is_none()
            });
            if let Some(other) = other {
                let before = self.readers(&id);
                let kept = self.artifacts.get_mut(&id).unwrap();
                kept.members.insert(other, Role::View);
                kept.sharing_revision += 1;
                self.tells_who_reads(&id, &before);
            }
        }
        Ok(())
    }

    pub(super) fn share(&mut self, by: By<'_>, id: &str, asked: &Value) -> Result<Value, Refused> {
        let (person, (kept, role)) = (by.person, self.readable(by, id)?);
        if role != Role::Owner {
            return Err(refused(403, "not_artifact_owner"));
        }
        if kept.now()["artifact_kind"] == "call_transcript" {
            return Err(refused(403, "transcript_fixed"));
        }
        if kept.room().is_some() {
            return Err(refused(400, "dm_scope_fixed"));
        }
        if asked["expected_sharing_revision"] != kept.sharing_revision {
            let Refused(status, mut why) = refused(409, "sharing_conflict");
            let now = self.sharing(by, id)?;
            why.as_object_mut()
                .unwrap()
                .extend(now.as_object().unwrap().clone());
            return Err(Refused(status, why));
        }
        let members = self.asked_members(&asked["members"], person)?;
        let scope = asked["scope"].as_str().unwrap_or("private").to_owned();
        let scope_role = Role::named(asked["scope_role"].as_str().unwrap_or("view"));
        let scope_role = scope_role.ok_or_else(|| refused(400, "invalid_role"))?;
        let before = self.readers(id);
        let kept = self.artifacts.get_mut(id).unwrap();
        if (&kept.scope, kept.scope_role, &kept.members) == (&scope, scope_role, &members) {
            return self.sharing(by, id);
        }
        kept.sharing_revision += 1;
        (kept.scope, kept.scope_role, kept.members) = (scope.clone(), scope_role, members);
        for revision in &mut kept.revisions {
            revision["scope"] = json!(scope);
        }
        self.tells_who_reads(id, &before);
        self.sharing(by, id)
    }

    /// Tells everybody who can read an artifact now and could not `before`, or cannot any more.
    fn tells_who_reads(&mut self, id: &str, before: &BTreeMap<String, Role>) {
        let number = self.artifacts[id].sharing_revision;
        let after = self.readers(id);
        for person in self.people.keys().cloned().collect::<Vec<_>>() {
            let now = after.get(&person);
            if before.get(&person) == now {
                continue;
            }
            let data = json!({
                "org_id": self.org_id, "artifact_id": id,
                "access": now.map_or("none", |role| role.name()),
                "sharing_revision": number, "ts_ms": now_ms(),
            });
            self.tells("artifact_access_changed", data, To::These([person].into()));
        }
    }
}

// ---- in the hands of a test ----------------------------------------------------------------------

impl OrgServer {
    /// Has the owner of an artifact say who may read it.
    pub fn shares(&self, person: &str, id: &str, scope: &str, members: &[(&str, &str)]) -> Value {
        let members: Vec<Value> = members
            .iter()
            .map(|(user_id, role)| json!({ "user_id": user_id, "role": role }))
            .collect();
        let done = {
            let mut state = self.state();
            let now = state.artifacts[id].sharing_revision;
            let asked = json!({
                "scope": scope, "scope_role": "edit", "members": members,
                "expected_sharing_revision": now,
            });
            state.share(
                By {
                    person,
                    host: false,
                },
                id,
                &asked,
            )
        };
        self.told();
        done.unwrap_or_else(|why| panic!("{}", why.1))
    }

    /// Who may read it, as its owner is told.
    pub fn shared(&self, id: &str) -> Value {
        let state = self.state();
        let owner = state.artifacts[id].owner().to_owned();
        let by = By {
            person: &owner,
            host: false,
        };
        state
            .sharing(by, id)
            .unwrap_or_else(|why| panic!("{}", why.1))
    }
}
