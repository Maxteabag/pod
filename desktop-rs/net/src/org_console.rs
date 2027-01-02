//! Authenticated admin operations. Keep status codes separate from server
//! text, which may contain personal data or single-use credentials.
use super::org::OrgHttpClient;
use clarp_core::org_client::compliance::{Posture, Write};
use clarp_core::org_client::{
    OrgApiRequest, OrgFailure, OrgInviteCreated, OrgMcpServer, console::*, parse_mcp_server,
};
use serde_json::Value;

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Denied,
    /// An agent of the member may not do this, for the reason that is given.
    /// They themselves can do what they could before.
    Agents(String),
    Unavailable,
    Invalid,
    BudgetConflict,
}

#[derive(Debug, Default)]
pub struct GroupDirectory {
    pub slugs: Vec<String>,
    /// The display name of each group that has one, by its slug.
    pub names: std::collections::BTreeMap<String, String>,
    /// Org's administrative revision, shared by group and budget writes.
    pub etag: Option<String>,
}

type Result<T> = std::result::Result<T, Failure>;

/// Who was turned away: the member, or an agent of theirs.
fn turned_away(status: u16, text: &str) -> Failure {
    let why = OrgFailure::read(status, text);
    if why.refuses_agents() { Failure::Agents(why.sentence()) } else { Failure::Denied }
}

#[derive(Clone, Copy)]
pub enum Revocation {
    Disable,
    Offboard,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RevocationReceipt {
    /// Older servers do not report the state of Host shutdown.
    pub pending_stops: Option<u64>,
}

impl RevocationReceipt {
    fn parse(id: &str, action: Revocation, response: &Value) -> Result<Self> {
        let ok = response.get("ok");
        if !response.is_object()
            || ok.is_some_and(|value| value.as_bool() != Some(true))
            || !response["error"].is_null()
        {
            return Err(Failure::Invalid);
        }
        // A legacy POST can have an empty object. A legacy PATCH confirms
        // the change with the disabled user instead of an explicit "ok".
        let user = &response["user"];
        let user_id = user.get("id");
        let active = user.get("active");
        if (response.get("user").is_some() && !user.is_object())
            || user_id.is_some_and(|v| v.as_str() != Some(id))
            || active.is_some_and(|v| v.as_bool() != Some(false))
        {
            return Err(Failure::Invalid);
        }
        if matches!(action, Revocation::Disable)
            && ok.is_none()
            && (user_id.is_none() || active.is_none())
        {
            return Err(Failure::Invalid);
        }
        let pending_stops = match &response["pending_stops"] {
            Value::Null => None,
            n => Some(n.as_u64().ok_or(Failure::Invalid)?),
        };
        Ok(Self { pending_stops })
    }
}

fn rows<T>(object: Value, key: &str, parse: fn(&Value) -> Option<T>) -> Result<Vec<T>> {
    object[key]
        .as_array()
        .ok_or(Failure::Invalid)?
        .iter()
        .map(|v| parse(v).ok_or(Failure::Invalid))
        .collect()
}

impl OrgHttpClient {
    async fn console(
        &self,
        method: &'static str,
        path: &str,
        id: Option<&str>,
        body: Option<Value>,
        expected: u16,
    ) -> Result<Value> {
        let req = self
            .api
            .console_request(method, path, id, body)
            .ok_or(Failure::Invalid)?;
        self.console_response(req, expected).await
    }

    async fn console_response(&self, req: OrgApiRequest, expected: u16) -> Result<Value> {
        let (status, _, text) = self.send_raw(req).await.map_err(|_| Failure::Unavailable)?;
        Self::console_body(status, &text, expected)
    }

    fn console_body(status: u16, text: &str, expected: u16) -> Result<Value> {
        match status {
            401 | 403 => Err(turned_away(status, text)),
            s if s != expected => Err(Failure::Unavailable),
            204 => Ok(Value::Null),
            _ => serde_json::from_str(text).map_err(|_| Failure::Invalid),
        }
    }

    /// Older servers only accept POST here. Their existing group choices
    /// still come from membership, spending and saved budgets.
    pub async fn group_directory(&self, org_id: &str) -> Result<GroupDirectory> {
        if org_id.trim().is_empty() {
            return Err(Failure::Invalid);
        }
        let req = self
            .api
            .console_request("GET", "/v1/groups", None, None)
            .ok_or(Failure::Invalid)?;
        let (status, etag, text) = self.send_raw(req).await.map_err(|_| Failure::Unavailable)?;
        if matches!(status, 404 | 405) {
            return Ok(GroupDirectory::default());
        }
        let response = Self::console_body(status, &text, 200)?;
        if response["org_id"].as_str() != Some(org_id) {
            return Err(Failure::Denied);
        }
        if !response["error"].is_null() || response.get("ok").is_some_and(|v| v != true) {
            return Err(Failure::Invalid);
        }
        let groups = rows(response, "groups", |group| {
            let slug = group["slug"].as_str()?;
            let name = group["name"].as_str().unwrap_or_default().trim();
            (!slug.is_empty() && slug.trim() == slug).then(|| (slug.to_owned(), name.to_owned()))
        })?;
        let slugs = groups.iter().map(|(slug, _)| slug.clone()).collect();
        let names = groups
            .into_iter()
            .filter(|(_, name)| !name.is_empty())
            .collect();
        Ok(GroupDirectory { slugs, names, etag })
    }

    pub async fn members(&self) -> Result<Vec<Member>> {
        rows(
            self.console("GET", "/v1/users", None, None, 200).await?,
            "users",
            Member::parse,
        )
    }

    /// The posture reports counts, never names. Reconcile an open editor
    /// with the current server policy before allowing another save.
    pub async fn compliance_servers(&self) -> Result<Vec<OrgMcpServer>> {
        rows(
            self.console("GET", "/v1/mcp/servers", None, None, 200)
                .await?,
            "servers",
            |row| {
                for key in ["allowed_tools", "requires_approval_tools"] {
                    if !row[key].as_array()?.iter().all(Value::is_string) {
                        return None;
                    }
                }
                let server = parse_mcp_server(row.as_object()?);
                (!server.id.trim().is_empty()).then_some(server)
            },
        )
    }

    /// Keep authorization loss distinct from a temporary refresh error.
    pub async fn console_managed_hosts(
        &self,
    ) -> Result<Vec<clarp_core::org_client::OrgManagedHost>> {
        let response = self
            .console_response(self.api.list_managed_hosts(), 200)
            .await?;
        let object = response.as_object().ok_or(Failure::Invalid)?;
        if !response["managed_hosts"].is_array() && !response["hosts"].is_array() {
            return Err(Failure::Invalid);
        }
        Ok(clarp_core::org_client::parse_managed_hosts_list(object))
    }

    pub async fn invitations(&self) -> Result<Vec<Invitation>> {
        rows(
            self.console("GET", "/v1/invites", None, None, 200).await?,
            "invites",
            Invitation::parse,
        )
    }

    pub async fn invite(&self, invite: &Invite, org_id: &str) -> Result<OrgInviteCreated> {
        let body = invite.body().ok_or(Failure::Invalid)?;
        destination(self.api.base_url(), org_id).ok_or(Failure::Invalid)?;
        let response = self
            .console("POST", "/v1/invites", None, Some(body), 201)
            .await?;
        created(&response, self.api.base_url(), org_id).ok_or(Failure::Invalid)
    }

    pub async fn revoke_invitation(&self, id: &str) -> Result<()> {
        self.console("DELETE", "/v1/invites", Some(id), None, 204)
            .await?;
        Ok(())
    }

    async fn post_offboard(&self, id: &str) -> Result<Value> {
        // Build the encoded user segment exactly as for PATCH.
        let mut req = self
            .api
            .console_request("POST", "/v1/users", Some(id), Some(serde_json::json!({})))
            .ok_or(Failure::Invalid)?;
        req.url.push_str("/offboard");
        self.console_response(req, 200).await
    }

    async fn patch_member(&self, id: &str, change: Change) -> Result<Value> {
        let body = change.body().ok_or(Failure::Invalid)?;
        self.console("PATCH", "/v1/users", Some(id), Some(body), 200)
            .await
    }

    pub async fn revoke_member_access(
        &self,
        id: &str,
        action: Revocation,
    ) -> Result<RevocationReceipt> {
        let response = match action {
            Revocation::Disable => self.patch_member(id, Change::Active(false)).await?,
            Revocation::Offboard => self.post_offboard(id).await?,
        };
        RevocationReceipt::parse(id, action, &response)
    }

    pub async fn offboard_member(&self, id: &str) -> Result<()> {
        self.revoke_member_access(id, Revocation::Offboard)
            .await
            .map(drop)
    }

    pub async fn change_member(&self, id: &str, change: Change) -> Result<Member> {
        let response = self.patch_member(id, change).await?;
        Member::parse(&response["user"])
            .filter(|row| row.person.id == id)
            .ok_or(Failure::Invalid)
    }

    pub async fn usage(&self) -> Result<Vec<Usage>> {
        rows(
            self.console("GET", "/v1/usage/summary?window=30d", None, None, 200)
                .await?,
            "rows",
            Usage::parse,
        )
    }

    pub async fn budgets(&self) -> Result<Vec<Budget>> {
        rows(
            self.console("GET", "/v1/usage/budgets", None, None, 200)
                .await?,
            "budgets",
            Budget::parse,
        )
    }

    pub async fn put_budget(
        &self,
        target: &Target,
        amount: f64,
        mode: Enforcement,
    ) -> Result<Budget> {
        self.put_budget_if_current(target, amount, mode, None).await
    }

    pub async fn put_budget_if_current(
        &self,
        target: &Target,
        amount: f64,
        mode: Enforcement,
        etag: Option<&str>,
    ) -> Result<Budget> {
        let body = target.body(amount, mode).ok_or(Failure::Invalid)?;
        let mut req = self
            .api
            .console_request("PUT", "/v1/usage/budgets", None, Some(body))
            .ok_or(Failure::Invalid)?;
        if let Some(tag) = etag {
            req.headers.push(("If-Match".into(), tag.into()));
        }
        let (status, _, text) = self.send_raw(req).await.map_err(|_| Failure::Unavailable)?;
        if status == 412 {
            return Err(Failure::BudgetConflict);
        }
        let response = Self::console_body(status, &text, 200)?;
        Budget::parse(&response["budget"])
            .filter(|row| &row.target == target)
            .ok_or(Failure::Invalid)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ChangeResult {
    Read,
    Saved,
    Conflict,
    Unconfirmed,
}

impl OrgHttpClient {
    /// Always read the authoritative state after a write, even if the
    /// response was lost. Never retry a mutation on a newer revision.
    pub async fn compliance(
        &self,
        org_id: &str,
        change: Option<Write>,
    ) -> Result<(Posture, ChangeResult)> {
        if org_id.trim().is_empty() {
            return Err(Failure::Invalid);
        }
        let mut receipt = None;
        let mut result = if let Some(change) = &change {
            let req = self
                .api
                .compliance_write(org_id, change.clone())
                .ok_or(Failure::Invalid)?;
            match self.send_raw(req).await {
                Ok((status @ (401 | 403), _, text)) => return Err(turned_away(status, &text)),
                Ok((409 | 412, _, _)) => ChangeResult::Conflict,
                Ok((200..=299, _, body)) => {
                    receipt = serde_json::from_str::<Value>(&body).ok();
                    ChangeResult::Unconfirmed
                }
                _ => ChangeResult::Unconfirmed,
            }
        } else {
            ChangeResult::Read
        };
        let req = self.api.compliance_posture().ok_or(Failure::Invalid)?;
        let value = self.console_response(req, 200).await?;
        let posture = Posture::parse(&value, org_id).ok_or(Failure::Invalid)?;
        if let (Some(change), Some(receipt)) = (change, receipt)
            && change.confirmed(&receipt, &posture)
        {
            result = ChangeResult::Saved;
        }
        Ok((posture, result))
    }
}
