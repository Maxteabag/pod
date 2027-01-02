//! A placement change takes the same lock as deletion and publication through the
//! maker's append. Each artifact, including all its placements, is a single log record.
use super::*;

enum Action {
    Add(String),
    Remove(String),
    Move(String),
    Set(BTreeSet<String>),
}

struct EditPlacement {
    action: Action,
    expected: Option<u64>,
    legacy: bool,
}

fn invalid(message: &str) -> ApiError {
    refused(StatusCode::BAD_REQUEST, message)
}

impl EditPlacement {
    fn parse(body: &[u8], legacy: bool) -> Result<Self, ApiError> {
        let data = object(body)?;
        let target = || {
            data.get("library_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| invalid("library_id must be a string"))
        };
        let action = if legacy {
            Action::Move(target()?)
        } else {
            match data.get("action").and_then(Value::as_str) {
                Some("add") => Action::Add(target()?),
                Some("remove") => Action::Remove(target()?),
                Some("move") => Action::Move(target()?),
                Some("set") => {
                    let ids = data
                        .get("library_ids")
                        .and_then(Value::as_array)
                        .ok_or_else(|| invalid("library_ids must be an array"))?;
                    let ids = ids
                        .iter()
                        .map(|id| {
                            id.as_str()
                                .map(str::to_owned)
                                .ok_or_else(|| invalid("library IDs must be strings"))
                        })
                        .collect::<Result<_, _>>()?;
                    Action::Set(ids)
                }
                _ => return Err(invalid("expected add, remove, move or set")),
            }
        };
        let expected = if legacy || matches!(action, Action::Add(_)) {
            None
        } else {
            let revision = data
                .get("if_revision")
                .and_then(Value::as_str)
                .and_then(|s| s.strip_prefix('m'))
                .and_then(|s| s.parse::<u64>().ok().filter(|n| n.to_string() == s))
                .ok_or_else(|| invalid("a valid if_revision is required"))?;
            Some(revision)
        };
        Ok(Self {
            action,
            expected,
            legacy,
        })
    }

    async fn apply(self, app: &App, id: String, reader: &Reader) -> Result<Value, ApiError> {
        let _guard = app.library_cache.library_writes.lock().await;
        let member = readable(app, reader, &id)
            .await?
            .ok_or_else(|| refused(StatusCode::NOT_FOUND, "artifact not found"))?;
        let view = member.agent.view();
        let stored = view
            .books
            .artifacts
            .get(&id)
            .filter(|a| artifact_is_listed(a))
            .ok_or_else(|| refused(StatusCode::NOT_FOUND, "artifact not found"))?;
        let mut libraries = catalog(&app.fleet.directory())?;
        let current = visible_placements(std::borrow::Cow::Borrowed(stored), &libraries);
        if self
            .expected
            .is_some_and(|rev| rev != current.memberships.generation())
        {
            return Err(conflict_with(
                app,
                &member,
                &current,
                "library_membership_changed",
                "The artifact's libraries changed. Read them again.",
            ));
        }
        let change = self
            .action
            .change(app, &member, &current, stored, &mut libraries)
            .await?;
        let done = ask_agent(
            &member,
            Want::Place {
                artifact_id: id.clone(),
                change,
                expected: self.expected,
            },
        )
        .await?;
        if done.changed {
            notify(app);
        }
        let primary = done.artifact["library_id"]
            .as_str()
            .ok_or_else(|| refused(StatusCode::INTERNAL_SERVER_ERROR, "missing primary library"))?;
        let label = name(&app.fleet.directory(), primary, &member.record.persona);
        let mut answer =
            json!({"ok":true, "artifact_id":id,"library_id":primary,"library_name":label});
        if !self.legacy {
            answer["library_ids"] = done.artifact["library_ids"].clone();
            answer["library_revision"] = done.artifact["library_revision"].clone();
        }
        Ok(answer)
    }
}

impl Action {
    async fn change(
        self,
        app: &App,
        member: &Member,
        current: &Artifact,
        stored: &Artifact,
        libraries: &mut Catalog,
    ) -> Result<Placement, ApiError> {
        let mut primary = current.effective_library_id();
        let own = home(&member.record);
        let mut extra = current.memberships.extras().clone();
        // Hints are prepared in memory. Even the last destination must be valid before
        // writing any hint. If the append fails a spare hint grants no access or membership.
        let mut changed = false;
        let mut remember = |id: &str| -> Result<i64, ApiError> {
            custom_id(id)?;
            reject_received(id)?;
            let row = libraries.get_mut(id).ok_or_else(missing)?;
            changed |= row.owners.insert(member.record.agent_id.clone());
            Ok(row.row.created_at)
        };
        match self {
            Self::Set(ids) => {
                extra.clear();
                for id in ids {
                    let stamp = remember(&id)?;
                    extra.insert(id, stamp);
                }
                // The wire order is irrelevant. Keep a selected primary or use the
                // lexicographically first checked ID. No checks means the maker's home.
                if extra.remove(&primary).is_none() {
                    primary = extra.pop_first().map_or(own, |(id, _)| id);
                }
            }
            Self::Add(id) => {
                reject_received(&id)?;
                if id != primary {
                    extra.insert(id.clone(), remember(&id)?);
                }
            }
            Self::Remove(id) => {
                reject_received(&id)?;
                if id == primary {
                    return Err(conflict_with(
                        app,
                        member,
                        current,
                        "primary_library",
                        "Move the primary library instead.",
                    ));
                }
                custom_id(&id)?;
                // An older Host may already have removed the destination.
                if !stored.memberships.extras().contains_key(&id) && !libraries.contains_key(&id) {
                    return Err(missing());
                }
                extra.remove(&id);
            }
            Self::Move(id) => {
                primary = if id.is_empty() || id == own {
                    own
                } else {
                    remember(&id)?;
                    id
                };
                extra.remove(&primary);
            }
        }
        if changed {
            save(app, libraries).await?;
        }
        Ok(Placement::Set { primary, extra })
    }
}

fn conflict_with(
    app: &App,
    member: &Member,
    artifact: &Artifact,
    code: &str,
    message: &str,
) -> ApiError {
    let primary = artifact.effective_library_id();
    let label = name(&app.fleet.directory(), &primary, &member.record.persona);
    let mut row =
        json!({"artifact_id":artifact.artifact_id,"library_id":primary,"library_name":label});
    artifact.show_memberships(&mut row);
    ApiError::custom(
        StatusCode::CONFLICT,
        message,
        json!({"error":message,"code":code,"current":row}),
    )
}

pub(in crate::library) async fn edit_placement(
    app: &App,
    id: &str,
    body: &[u8],
    principal: &Principal,
    headers: &HeaderMap,
    legacy: bool,
) -> Result<Value, ApiError> {
    events::full(principal)?;
    let edit = EditPlacement::parse(body, legacy)?;
    let reader = reader_of(app, Some(principal), headers).await?;
    let app = app.clone();
    let id = id.to_owned();
    committed(async move { edit.apply(&app, id, &reader).await }).await
}
