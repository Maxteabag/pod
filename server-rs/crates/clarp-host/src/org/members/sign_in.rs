//! The member's own sign-in, for what a Host may not do: what it is, and how it is renewed.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::server::{OrgRefusal, Server};
use super::{Membership, Orgs, held, now_ms};

/// An access token is renewed this long before it ends.
const RENEW_BEFORE_MS: i64 = 60_000;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct DeviceSession {
    /// The device it is known by there, which takes this computer's sign-in with it when it goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at_ms: i64,
}

pub(in crate::org) fn no_member_sign_in() -> OrgRefusal {
    OrgRefusal::new(
        409,
        "no_member_sign_in",
        "This computer signs in to the organization as a Host alone, which may not do this. Join \
         it with an invitation to do it from here.",
    )
}

/// What a member's sign-in says it is on. Their chats with one other person are shown in an app,
/// and not to a computer that signs in as they do.
pub(in crate::org) const DEVICE_KIND: &str = "host";

impl DeviceSession {
    /// What is asked to have a sign-in renewed.
    pub(in crate::org) fn renews(refresh_token: &str) -> Value {
        json!({ "refresh_token": refresh_token, "device_kind": DEVICE_KIND })
    }

    /// A member's sign-in out of what the server answered to a join or a renewal.
    pub(crate) fn read(answer: &Value) -> Option<Self> {
        let text = |key: &str| {
            answer[key]
                .as_str()
                .map(str::trim)
                .filter(|text| crate::peers::valid_token(text))
                .map(str::to_string)
        };
        let seconds = answer["expires_in"].as_i64().unwrap_or(3_600).max(0);
        let device_id = answer["device_id"].as_str().map(str::to_string);
        Some(Self {
            device_id: device_id.filter(|id| !id.is_empty()),
            access_token: text("access_token")?,
            refresh_token: text("refresh_token")?,
            expires_at_ms: now_ms().saturating_add(seconds.saturating_mul(1_000)),
        })
    }
}

impl Orgs {
    /// The way to an organization's server signed in as the member and not as the Host, with a
    /// sign-in that is still good. The new one is kept before it is used: the server takes the
    /// old one once. Only who needs this same sign-in waits while the server makes it.
    pub(crate) fn device(&self, member: &Membership) -> Result<Server, OrgRefusal> {
        let _one = held(&member.renewing);
        let joined = member.joined();
        let device = joined.device.ok_or_else(no_member_sign_in)?;
        if device.expires_at_ms - now_ms() > RENEW_BEFORE_MS {
            return Ok(Server::new(&joined.url, &device.access_token));
        }
        let asked = DeviceSession::renews(&device.refresh_token);
        let answer = Server::new(&joined.url, "").post("/v1/auth/refresh", &asked);
        let renewed = answer.and_then(|answer| {
            let renewed = DeviceSession::read(&answer);
            let mut renewed = renewed.ok_or_else(|| OrgRefusal::unreadable(&joined.url))?;
            renewed.device_id = renewed.device_id.or(device.device_id);
            Ok(renewed)
        });
        let now = self.renewed(member, &device.refresh_token, renewed)?;
        Ok(Server::new(&joined.url, &now.access_token))
    }

    /// Keeps the sign-in a server made in exchange for `old`, and answers the one that counts:
    /// where the organization was joined anew meanwhile that is the one it was joined with, also
    /// where the server no longer took the old one, and where it was left there is none.
    fn renewed(
        &self,
        member: &Membership,
        old: &str,
        renewed: Result<DeviceSession, OrgRefusal>,
    ) -> Result<DeviceSession, OrgRefusal> {
        let one = held(&self.0.writing);
        let mut joined = member.joined();
        if member.has_left() {
            return Err(OrgRefusal::not_joined(&joined.org_id));
        }
        let now = joined.device.take().ok_or_else(no_member_sign_in)?;
        if now.refresh_token != old {
            return Ok(now);
        }
        let renewed = renewed?;
        joined.device = Some(renewed.clone());
        self.keep(&one, |file| {
            file.orgs.insert(joined.org_id.clone(), joined.clone());
        })?;
        member.joined_as(joined);
        Ok(renewed)
    }
}
