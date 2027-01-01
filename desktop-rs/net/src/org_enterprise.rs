//! Enterprise HTTP operations on [`OrgHttpClient`]:
//! - Org Discovery (`GET /.well-known/pod-org.json`)
//! - User Managed Host Provisioning (`POST /v1/me/host`)
//! - Org & Group Skills CRUD (`GET/POST/PUT/DELETE /v1/skills`)
//! - Org & Group MCP Servers CRUD (`GET/POST/PUT/DELETE /v1/mcp/servers`)
//! - Org & Group Model Routing (`GET/PUT /v1/routing/org`, `/v1/groups/{slug}/routing`)
//! - Managed Hosts Registry (`GET/POST/DELETE /v1/managed-hosts`)

use clarp_core::org_client::{
    self, OrgCreateManagedHost, OrgDiscovery, OrgFailure, OrgManagedHost, OrgMcpServer,
    OrgRegisterMcpServer, OrgRoutingPolicy, OrgSkill, OrgUpsertSkill, ProvisionedManagedHost,
};

use super::org::OrgHttpClient;
use super::org_people::Answer;
use std::time::{Duration, Instant};

// i18n: chat, why a message to an agent on an organization computer may not have arrived
pub fn unconfirmed() -> String {
    clarp_core::tr!("The organization did not confirm the message.")
}

// i18n: chat, why a message to an agent on an organization computer was not sent
fn undelivered() -> String {
    clarp_core::tr!("The organization could not deliver the message.")
}

impl OrgHttpClient {
    pub async fn discover_org(&self) -> Result<OrgDiscovery, String> {
        let (_, _, obj) = self.send_object(self.api.discover_org()).await?;
        Ok(org_client::parse_org_discovery(&obj))
    }

    pub async fn wake_intent(&self, host: &str) -> Result<(), String> {
        self.send_object(self.api.wake_intent(host)).await.map(|_| ())
    }

    /// Only a matching Host receipt may enter the normal send-success path.
    pub async fn buffered_send(
        &self,
        host: &str,
        body: serde_json::Value,
        mut progress: impl FnMut(&'static str),
    ) -> Result<clarp_core::json::Object, String> {
        let session = body["session"].clone();
        let (_, _, mut reply) = self.send_object(self.api.buffer_send(host, body)).await?;
        let id = clarp_core::json::string(&reply, "id");
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(unconfirmed());
        }
        let mut previous = "";
        loop {
            if reply.get("id").and_then(|v| v.as_str()) != Some(id.as_str()) {
                return Err(unconfirmed());
            }
            let stage = match reply.get("status").and_then(|v| v.as_str()) {
                Some("delivered") => {
                    return reply.remove("host_response")
                        .filter(|v| v["ok"] == true && v["session"] == session)
                        .and_then(|v| v.as_object().cloned())
                        .ok_or_else(unconfirmed);
                }
                Some("buffered_at_edge") => "buffered_at_edge",
                Some("dispatched") => "dispatched",
                Some("revoked") => {
                    // i18n: chat, why a message was not sent: the organization has taken away your access
                    return Err(clarp_core::tr!("You no longer have access to this organization."));
                }
                Some("failed") => return Err(undelivered()),
                _ => return Err(unconfirmed()),
            };
            if previous != stage {
                progress(stage);
                previous = stage;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            // A lost poll cannot undo edge acceptance. Retry only the read,
            // bounded by the engine's end-to-end delivery deadline.
            reply = loop {
                match self.send_raw(self.api.buffered_status(&id)).await {
                    Err(_) | Ok((408 | 429 | 500..=599, _, _)) => {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                    Ok((code, etag, body)) => break Self::decode_object(code, etag, body)?.2,
                }
            };
        }
    }

    /// A refusal keeps its reason: a device that waits to be let in gets no
    /// computer yet, which is not a role that is too small.
    pub async fn provision_my_host(&self) -> Answer<ProvisionedManagedHost> {
        // Only this explicit server receipt allows a replay. Keep the same
        // member and origin, and let cancellation drop the in-flight retry.
        let request = self.api.provision_my_host();
        let limit = Instant::now() + Duration::from_secs(120);
        let mut delay = Duration::from_secs(1);
        loop {
            match self.asked(request.clone()).await {
                Err(OrgFailure::Refused { status: 503, code, .. })
                    if code == "host_preparing" && Instant::now() + delay < limit =>
                {
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_secs(8));
                }
                answer => return answer.map(|found| org_client::parse_provisioned_managed_host(&found)),
            }
        }
    }

    pub async fn list_skills_scoped(&self, scope: Option<&str>) -> Result<Vec<OrgSkill>, String> {
        let (_, _, obj) = self.send_object(self.api.list_skills_scoped(scope)).await?;
        Ok(org_client::parse_skills_list(&obj))
    }

    pub async fn upsert_skill(&self, req: &OrgUpsertSkill) -> Result<OrgSkill, String> {
        let (_, _, obj) = self.send_object(self.api.upsert_skill(req)).await?;
        let mut skill = org_client::parse_skill(&obj);
        if skill.content.is_empty() {
            skill.content = req.content.clone();
        }
        Ok(skill)
    }

    pub async fn delete_skill(&self, id: &str) -> Result<(), String> {
        let _ = self.send_object(self.api.delete_skill(id)).await?;
        Ok(())
    }

    pub async fn list_mcp_servers_scoped(
        &self,
        scope: Option<&str>,
    ) -> Result<Vec<OrgMcpServer>, String> {
        let (_, _, obj) = self
            .send_object(self.api.list_mcp_servers_scoped(scope))
            .await?;
        Ok(org_client::parse_mcp_servers_list(&obj))
    }

    pub async fn update_mcp_server(
        &self,
        id: &str,
        server: &OrgRegisterMcpServer,
    ) -> Result<OrgMcpServer, String> {
        let (_, _, obj) = self
            .send_object(self.api.update_mcp_server(id, server))
            .await?;
        Ok(org_client::parse_mcp_server(&obj))
    }

    pub async fn delete_mcp_server(&self, id: &str) -> Result<(), String> {
        let _ = self.send_object(self.api.delete_mcp_server(id)).await?;
        Ok(())
    }

    pub async fn get_org_routing(&self) -> Result<OrgRoutingPolicy, String> {
        let (_, _, obj) = self.send_object(self.api.get_org_routing()).await?;
        Ok(org_client::parse_routing_policy(&obj))
    }

    pub async fn set_org_routing(&self, policy: &OrgRoutingPolicy) -> Result<OrgRoutingPolicy, String> {
        let (_, _, obj) = self.send_object(self.api.set_org_routing(policy)).await?;
        let parsed = org_client::parse_routing_policy(&obj);
        if parsed.profiles.is_empty() && parsed.gateway_url.is_empty() {
            Ok(policy.clone())
        } else {
            Ok(parsed)
        }
    }

    pub async fn get_group_routing(&self, slug: &str) -> Result<OrgRoutingPolicy, String> {
        let (_, _, obj) = self.send_object(self.api.get_group_routing(slug)).await?;
        Ok(org_client::parse_routing_policy(&obj))
    }

    pub async fn set_group_routing(
        &self,
        slug: &str,
        policy: &OrgRoutingPolicy,
    ) -> Result<OrgRoutingPolicy, String> {
        let (_, _, obj) = self
            .send_object(self.api.set_group_routing(slug, policy))
            .await?;
        let parsed = org_client::parse_routing_policy(&obj);
        if parsed.profiles.is_empty() && parsed.gateway_url.is_empty() {
            Ok(policy.clone())
        } else {
            Ok(parsed)
        }
    }

    pub async fn list_managed_hosts(&self) -> Result<Vec<OrgManagedHost>, String> {
        let (_, _, obj) = self.send_object(self.api.list_managed_hosts()).await?;
        Ok(org_client::parse_managed_hosts_list(&obj))
    }

    pub async fn create_managed_host(
        &self,
        req: &OrgCreateManagedHost,
    ) -> Result<OrgManagedHost, String> {
        let (_, _, obj) = self
            .send_object(self.api.create_managed_host(req))
            .await?;
        Ok(org_client::parse_managed_host(&obj))
    }

    pub async fn delete_managed_host(&self, id: &str) -> Result<(), String> {
        let _ = self.send_object(self.api.delete_managed_host(id)).await?;
        Ok(())
    }
}
