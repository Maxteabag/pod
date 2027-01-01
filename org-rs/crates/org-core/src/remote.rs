//! Whether what a member says may leave the machines of the organization.
use crate::ApiError;
use rusqlite::Connection;

pub enum Remote {
    Voice,
    Chat,
}

fn restricted(class: &str) -> bool {
    !matches!(class, "public" | "internal")
}

impl Remote {
    fn denied(&self) -> ApiError {
        match self {
            Self::Voice => {
                ApiError::forbidden("voice_forbidden", "remote voice is restricted by policy")
            }
            Self::Chat => {
                ApiError::forbidden("chat_forbidden", "remote chat is restricted by policy")
            }
        }
    }

    /// By the rules that hold for everybody.
    pub fn check_for_all(&self, conn: &Connection) -> Result<(), ApiError> {
        let org: crate::OrgPolicy = crate::get_meta_conn(conn, "org_policy")?
            .map(|raw| serde_json::from_str(&raw))
            .transpose()
            .map_err(|_| self.denied())?
            .unwrap_or_default();
        let voice = matches!(self, Self::Voice);
        if (voice && org.require_local_stt) || restricted(&org.data_classification) {
            return Err(self.denied());
        }
        Ok(())
    }

    pub fn check(&self, conn: &Connection, user_id: &str) -> Result<(), ApiError> {
        self.check_for_all(conn)?;
        let voice = matches!(self, Self::Voice);
        let mut stmt = conn.prepare_cached(
            "SELECT g.data_classification,g.policy_json FROM groups g
         JOIN group_members gm ON gm.group_id=g.id WHERE gm.user_id=?1",
        )?;
        let mut rows = stmt.query([user_id])?;
        while let Some(row) = rows.next()? {
            let policy: crate::GroupPolicy =
                serde_json::from_str(&row.get::<_, String>(1)?).map_err(|_| self.denied())?;
            if restricted(&row.get::<_, String>(0)?)
                || policy
                    .data_classification
                    .as_deref()
                    .is_some_and(restricted)
                || (voice && policy.require_local_stt == Some(true))
            {
                return Err(self.denied());
            }
        }
        Ok(())
    }
}
