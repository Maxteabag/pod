//! Whether what a member says may leave the machines of the organization.
use crate::ApiError;
use rusqlite::Connection;

pub enum Remote {
    Voice,
    Chat,
}

impl Remote {
    pub fn check(&self, conn: &Connection, user_id: &str) -> Result<(), ApiError> {
        let denied = || match self {
            Self::Voice => {
                ApiError::forbidden("voice_forbidden", "remote voice is restricted by policy")
            }
            Self::Chat => {
                ApiError::forbidden("chat_forbidden", "remote chat is restricted by policy")
            }
        };
        let restricted = |class: &str| !matches!(class, "public" | "internal");
        let voice = matches!(self, Self::Voice);
        let org: crate::OrgPolicy = crate::get_meta_conn(conn, "org_policy")?
            .map(|raw| serde_json::from_str(&raw))
            .transpose()
            .map_err(|_| denied())?
            .unwrap_or_default();
        if (voice && org.require_local_stt) || restricted(&org.data_classification) {
            return Err(denied());
        }
        let mut stmt = conn.prepare_cached(
            "SELECT g.data_classification,g.policy_json FROM groups g
         JOIN group_members gm ON gm.group_id=g.id WHERE gm.user_id=?1",
        )?;
        let mut rows = stmt.query([user_id])?;
        while let Some(row) = rows.next()? {
            let policy: crate::GroupPolicy =
                serde_json::from_str(&row.get::<_, String>(1)?).map_err(|_| denied())?;
            if restricted(&row.get::<_, String>(0)?)
                || policy
                    .data_classification
                    .as_deref()
                    .is_some_and(restricted)
                || (voice && policy.require_local_stt == Some(true))
            {
                return Err(denied());
            }
        }
        Ok(())
    }
}
