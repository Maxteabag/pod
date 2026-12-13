//! The request identifies a current finding. It cannot supply SQL, a URL, policy data or a cap.
use org_core::{bump_policy_revision_conn, ApiError};
use rusqlite::{params, Connection};

pub(super) enum Fix {
    DisableRawModels,
    EnableManagedMode,
    RequireLocalStt,
    RequireConnectorApproval(String),
    ApproveTools {
        id: String,
        approvals: Vec<String>,
    },
    HardBudget {
        user: Option<String>,
        group: Option<String>,
    },
}

impl Fix {
    pub fn apply(&self, conn: &Connection, actor: &str, now: i64) -> Result<(), ApiError> {
        let changed = match self {
            Self::RequireConnectorApproval(id) => {
                pod_oauth::require_write_approval(conn, actor, id)
                    .map_err(|_| ApiError::conflict("connector_changed", "reload connector policy"))?;
                1
            }
            Self::DisableRawModels | Self::EnableManagedMode => {
                let (path, value) = match self {
                    Self::DisableRawModels => ("$.allow_raw_models", "false"),
                    _ => ("$.managed_mode", "true"),
                };
                conn.execute(
                    "UPDATE routing_policies SET policy_json=json_set(policy_json,?1,json(?2)),
                     updated_by=?3,updated_at_ms=?4 WHERE scope='org'",
                    params![path, value, actor, now],
                )?
            }
            Self::RequireLocalStt => conn.execute(
                "INSERT INTO org_meta(key,value) VALUES ('org_policy','{\"require_local_stt\":true}')
                 ON CONFLICT(key) DO UPDATE SET value=json_set(value,'$.require_local_stt',json('true'))",
                [],
            )?,
            Self::ApproveTools { id, approvals } => conn.execute(
                "UPDATE mcp_servers SET requires_approval_tools_json=?1,updated_at=?2
                 WHERE id=?3 AND enabled=1 AND transport='streamable_http'",
                params![serde_json::to_string(approvals)?, now, id],
            )?,
            Self::HardBudget { user, group } => conn.execute(
                "UPDATE usage_budgets SET enforcement='hard'
                 WHERE user_id IS ?1 AND group_id IS ?2 AND enforcement='soft'",
                params![user, group],
            )?,
        };
        if changed != 1 {
            return Err(ApiError::conflict("setting_changed", "reload posture"));
        }
        if !matches!(self, Self::HardBudget { .. }) {
            bump_policy_revision_conn(conn)?;
        }
        Ok(())
    }
}
