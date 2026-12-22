use super::*;

impl Store {
    pub(crate) fn list_presets(&self) -> Result<Vec<LockdownPreset>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, description, allowed_sessions_json, default_duration_mins,
                    is_default, created_at_ms, updated_at_ms
             FROM lockdown_presets
             ORDER BY is_default DESC, created_at_ms ASC",
        )?;
        let presets = stmt
            .query_map([], |r| {
                let allowed_json: String = r.get(3)?;
                let allowed_sessions: Vec<String> =
                    serde_json::from_str(&allowed_json).unwrap_or_default();
                Ok(LockdownPreset {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    description: r.get(2)?,
                    allowed_sessions,
                    default_duration_mins: r.get(4)?,
                    is_default: r.get::<_, i64>(5)? != 0,
                    created_at_ms: r.get(6)?,
                    updated_at_ms: r.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(presets)
    }

    pub(crate) fn get_preset(&self, id: &str) -> Result<Option<LockdownPreset>, StoreError> {
        let preset = self
            .conn
            .query_row(
                "SELECT id, name, description, allowed_sessions_json, default_duration_mins,
                        is_default, created_at_ms, updated_at_ms
                 FROM lockdown_presets WHERE id = ?1",
                params![id],
                |r| {
                    let allowed_json: String = r.get(3)?;
                    let allowed_sessions: Vec<String> =
                        serde_json::from_str(&allowed_json).unwrap_or_default();
                    Ok(LockdownPreset {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        description: r.get(2)?,
                        allowed_sessions,
                        default_duration_mins: r.get(4)?,
                        is_default: r.get::<_, i64>(5)? != 0,
                        created_at_ms: r.get(6)?,
                        updated_at_ms: r.get(7)?,
                    })
                },
            )
            .optional()?;
        Ok(preset)
    }

    pub(crate) fn create_preset(
        &self,
        now_ms: i64,
        name: String,
        description: String,
        allowed_sessions: &[String],
        default_duration_mins: i64,
    ) -> Result<LockdownPreset, StoreError> {
        let name: String = name.trim().chars().take(120).collect();
        if name.is_empty() {
            return Err(StoreError::BadInput("preset name is required".to_string()));
        }
        let description: String = description.trim().chars().take(500).collect();
        let allowed_sessions = normalize_sessions(allowed_sessions);
        let default_duration_mins =
            default_duration_mins.clamp(MIN_PRESET_DURATION_MINS, MAX_PRESET_DURATION_MINS);
        let id = format!("lkp-{}", crate::ids::hex(6));
        let allowed_json =
            serde_json::to_string(&allowed_sessions).unwrap_or_else(|_| "[]".to_string());
        self.conn.execute(
            "INSERT INTO lockdown_presets
             (id, name, description, allowed_sessions_json, default_duration_mins, is_default, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7)",
            params![
                id,
                name,
                description,
                allowed_json,
                default_duration_mins,
                now_ms,
                now_ms
            ],
        )?;
        Ok(LockdownPreset {
            id,
            name,
            description,
            allowed_sessions,
            default_duration_mins,
            is_default: false,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        })
    }

    /// Updates a preset definition. NEVER modifies `lockdown_state` (the active whitelist stays frozen!).
    pub(crate) fn update_preset(
        &self,
        now_ms: i64,
        id: &str,
        name: Option<String>,
        description: Option<String>,
        allowed_sessions: Option<Vec<String>>,
        default_duration_mins: Option<i64>,
    ) -> Result<LockdownPreset, StoreError> {
        let existing = self
            .get_preset(id)?
            .ok_or_else(|| StoreError::NotFound("preset not found".to_string()))?;

        let next_name: String = name
            .unwrap_or(existing.name)
            .trim()
            .chars()
            .take(120)
            .collect();
        if next_name.is_empty() {
            return Err(StoreError::BadInput(
                "preset name cannot be empty".to_string(),
            ));
        }
        let next_description: String = description
            .unwrap_or(existing.description)
            .trim()
            .chars()
            .take(500)
            .collect();
        let next_allowed = match allowed_sessions {
            Some(sessions) => {
                let normalized = normalize_sessions(&sessions);
                if id == BUILTIN_FULL_PRESET_ID && !normalized.is_empty() {
                    return Err(StoreError::BadInput(
                        "Full Lockdown preset must have zero whitelisted agents".to_string(),
                    ));
                }
                normalized
            }
            None => existing.allowed_sessions,
        };
        let next_duration = default_duration_mins
            .unwrap_or(existing.default_duration_mins)
            .clamp(MIN_PRESET_DURATION_MINS, MAX_PRESET_DURATION_MINS);
        let allowed_json =
            serde_json::to_string(&next_allowed).unwrap_or_else(|_| "[]".to_string());

        self.conn.execute(
            "UPDATE lockdown_presets
             SET name = ?1, description = ?2, allowed_sessions_json = ?3,
                 default_duration_mins = ?4, updated_at_ms = ?5
             WHERE id = ?6",
            params![
                next_name,
                next_description,
                allowed_json,
                next_duration,
                now_ms,
                id
            ],
        )?;

        Ok(LockdownPreset {
            id: existing.id,
            name: next_name,
            description: next_description,
            allowed_sessions: next_allowed,
            default_duration_mins: next_duration,
            is_default: existing.is_default,
            created_at_ms: existing.created_at_ms,
            updated_at_ms: now_ms,
        })
    }

    /// Deletes a custom preset. NEVER modifies `lockdown_state`.
    pub(crate) fn delete_preset(&self, id: &str) -> Result<(), StoreError> {
        if id == BUILTIN_FULL_PRESET_ID {
            return Err(StoreError::BadInput(
                "built-in Full Lockdown preset cannot be deleted".to_string(),
            ));
        }
        let affected = self
            .conn
            .execute("DELETE FROM lockdown_presets WHERE id = ?1", params![id])?;
        if affected == 0 {
            return Err(StoreError::NotFound("preset not found".to_string()));
        }
        Ok(())
    }

    // MARK: - Schedules
}
