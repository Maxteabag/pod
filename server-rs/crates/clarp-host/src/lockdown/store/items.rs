use super::*;

impl Store {
    pub(crate) fn list_schedules(&self) -> Result<Vec<LockdownSchedule>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, enabled, days_json, start_time, end_time, timezone, created_at_ms, updated_at_ms
             FROM lockdown_schedules
             ORDER BY created_at_ms ASC",
        )?;
        let schedules = stmt
            .query_map([], |r| {
                let days_json: String = r.get(3)?;
                let days: Vec<u8> = serde_json::from_str(&days_json).unwrap_or_default();
                Ok(LockdownSchedule {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    enabled: r.get::<_, i64>(2)? != 0,
                    days,
                    start_time: r.get(4)?,
                    end_time: r.get(5)?,
                    timezone: r.get(6)?,
                    created_at_ms: r.get(7)?,
                    updated_at_ms: r.get(8)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(schedules)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_schedule(
        &self,
        now_ms: i64,
        name: String,
        enabled: bool,
        days: &[u8],
        start_time: &str,
        end_time: &str,
        timezone: &str,
    ) -> Result<LockdownSchedule, StoreError> {
        let (days, start_time, end_time, timezone) =
            validate_schedule_fields(days, start_time, end_time, timezone)
                .map_err(StoreError::BadInput)?;
        let id = format!("lks-{}", crate::ids::hex(6));
        let name: String = name.trim().chars().take(120).collect();
        let days_json = serde_json::to_string(&days).unwrap_or_else(|_| "[]".to_string());
        self.conn.execute(
            "INSERT INTO lockdown_schedules
             (id, name, enabled, days_json, start_time, end_time, timezone, last_triggered_window_ms, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?9)",
            params![
                id,
                name,
                i64::from(enabled),
                days_json,
                start_time,
                end_time,
                timezone,
                now_ms,
                now_ms
            ],
        )?;
        Ok(LockdownSchedule {
            id,
            name,
            enabled,
            days,
            start_time,
            end_time,
            timezone,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        })
    }

    /// Updates a future schedule. NEVER touches `lockdown_state`!
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update_schedule(
        &self,
        now_ms: i64,
        id: &str,
        name: Option<String>,
        enabled: Option<bool>,
        days: Option<Vec<u8>>,
        start_time: Option<String>,
        end_time: Option<String>,
        timezone: Option<String>,
    ) -> Result<LockdownSchedule, StoreError> {
        let existing = self
            .list_schedules()?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| StoreError::NotFound("schedule not found".to_string()))?;

        let next_name: String = name
            .unwrap_or(existing.name)
            .trim()
            .chars()
            .take(120)
            .collect();
        let next_enabled = enabled.unwrap_or(existing.enabled);
        let raw_days = days.unwrap_or(existing.days);
        let raw_start = start_time.unwrap_or(existing.start_time);
        let raw_end = end_time.unwrap_or(existing.end_time);
        let raw_tz = timezone.unwrap_or(existing.timezone);

        let (next_days, next_start, next_end, next_tz) =
            validate_schedule_fields(&raw_days, &raw_start, &raw_end, &raw_tz)
                .map_err(StoreError::BadInput)?;
        let days_json = serde_json::to_string(&next_days).unwrap_or_else(|_| "[]".to_string());

        self.conn.execute(
            "UPDATE lockdown_schedules
             SET name = ?1, enabled = ?2, days_json = ?3, start_time = ?4, end_time = ?5, timezone = ?6, updated_at_ms = ?7
             WHERE id = ?8",
            params![
                next_name,
                i64::from(next_enabled),
                days_json,
                next_start,
                next_end,
                next_tz,
                now_ms,
                id
            ],
        )?;

        Ok(LockdownSchedule {
            id: existing.id,
            name: next_name,
            enabled: next_enabled,
            days: next_days,
            start_time: next_start,
            end_time: next_end,
            timezone: next_tz,
            created_at_ms: existing.created_at_ms,
            updated_at_ms: now_ms,
        })
    }

    /// Deletes a future schedule. NEVER touches `lockdown_state`!
    pub(crate) fn delete_schedule(&self, id: &str) -> Result<(), StoreError> {
        let affected = self
            .conn
            .execute("DELETE FROM lockdown_schedules WHERE id = ?1", params![id])?;
        if affected == 0 {
            return Err(StoreError::NotFound("schedule not found".to_string()));
        }
        Ok(())
    }

    // MARK: - Notes

    pub(crate) fn list_notes(&self) -> Result<Vec<LockdownNote>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, text, created_at_ms, updated_at_ms, processed, attachments_json
             FROM lockdown_notes
             ORDER BY created_at_ms DESC",
        )?;
        let notes = stmt
            .query_map([], |r| {
                let att_json: String = r.get(5)?;
                let attachments: Vec<LockdownAttachment> =
                    serde_json::from_str(&att_json).unwrap_or_default();
                Ok(LockdownNote {
                    id: r.get(0)?,
                    text: r.get(1)?,
                    created_at_ms: r.get(2)?,
                    updated_at_ms: r.get(3)?,
                    processed: r.get::<_, i64>(4)? != 0,
                    attachments,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(notes)
    }

    pub(crate) fn create_note(
        &self,
        now_ms: i64,
        text: &str,
        attachments: Vec<LockdownAttachment>,
    ) -> Result<LockdownNote, StoreError> {
        let trimmed = text.trim();
        let attachments = validate_attachments(attachments)?;
        if trimmed.is_empty() && attachments.is_empty() {
            return Err(StoreError::BadInput(
                "note text or attachment is required".to_string(),
            ));
        }
        if trimmed.len() > 32 * 1024 {
            return Err(StoreError::BadInput(
                "note text exceeds 32 KiB limit".to_string(),
            ));
        }
        let id = format!("lkn-{}", crate::ids::hex(6));
        let att_json = serde_json::to_string(&attachments).unwrap_or_else(|_| "[]".to_string());
        self.conn.execute(
            "INSERT INTO lockdown_notes (id, text, created_at_ms, updated_at_ms, processed, attachments_json)
             VALUES (?1, ?2, ?3, ?4, 0, ?5)",
            params![id, trimmed, now_ms, now_ms, att_json],
        )?;
        Ok(LockdownNote {
            id,
            text: trimmed.to_string(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            processed: false,
            attachments,
        })
    }

    pub(crate) fn update_note(
        &self,
        now_ms: i64,
        id: &str,
        text: Option<&str>,
        processed: Option<bool>,
        attachments: Option<Vec<LockdownAttachment>>,
    ) -> Result<(LockdownNote, bool), StoreError> {
        let existing: Option<LockdownNote> = self
            .conn
            .query_row(
                "SELECT id, text, created_at_ms, updated_at_ms, processed, attachments_json
                 FROM lockdown_notes WHERE id = ?1",
                params![id],
                |r| {
                    let att_json: String = r.get(5)?;
                    let attachments: Vec<LockdownAttachment> =
                        serde_json::from_str(&att_json).unwrap_or_default();
                    Ok(LockdownNote {
                        id: r.get(0)?,
                        text: r.get(1)?,
                        created_at_ms: r.get(2)?,
                        updated_at_ms: r.get(3)?,
                        processed: r.get::<_, i64>(4)? != 0,
                        attachments,
                    })
                },
            )
            .optional()?;
        let existing =
            existing.ok_or_else(|| StoreError::NotFound("note not found".to_string()))?;

        // Compare under the store lock after validation and upload-id deduplication.
        let (next_attachments, added) = match attachments {
            Some(atts) => {
                let next = validate_attachments(atts)?;
                let added = next.iter().any(|a| {
                    !existing
                        .attachments
                        .iter()
                        .any(|old| old.upload_id == a.upload_id)
                });
                (next, added)
            }
            None => (existing.attachments, false),
        };
        let next_text = match text {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() && next_attachments.is_empty() {
                    return Err(StoreError::BadInput(
                        "note text cannot be empty without attachments".to_string(),
                    ));
                }
                if trimmed.len() > 32 * 1024 {
                    return Err(StoreError::BadInput(
                        "note text exceeds 32 KiB limit".to_string(),
                    ));
                }
                trimmed.to_string()
            }
            None => existing.text,
        };
        let next_processed = processed.unwrap_or(existing.processed);
        let att_json =
            serde_json::to_string(&next_attachments).unwrap_or_else(|_| "[]".to_string());
        self.conn.execute(
            "UPDATE lockdown_notes
             SET text = ?1, processed = ?2, attachments_json = ?3, updated_at_ms = ?4
             WHERE id = ?5",
            params![next_text, i64::from(next_processed), att_json, now_ms, id],
        )?;
        Ok((
            LockdownNote {
                id: existing.id,
                text: next_text,
                created_at_ms: existing.created_at_ms,
                updated_at_ms: now_ms,
                processed: next_processed,
                attachments: next_attachments,
            },
            added,
        ))
    }

    pub(crate) fn add_note_attachment(
        &self,
        now_ms: i64,
        id: &str,
        attachment: LockdownAttachment,
    ) -> Result<(LockdownNote, bool), StoreError> {
        let existing = self
            .list_notes()?
            .into_iter()
            .find(|n| n.id == id)
            .ok_or_else(|| StoreError::NotFound("note not found".to_string()))?;
        let mut next = existing.attachments;
        next.push(attachment);
        self.update_note(now_ms, id, None, None, Some(next))
    }

    pub(crate) fn delete_note(&self, id: &str) -> Result<(), StoreError> {
        let affected = self
            .conn
            .execute("DELETE FROM lockdown_notes WHERE id = ?1", params![id])?;
        if affected == 0 {
            return Err(StoreError::NotFound("note not found".to_string()));
        }
        Ok(())
    }
}
