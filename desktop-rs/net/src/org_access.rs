//! A member's access to an organization: whether it still counts, and new
//! access when it does not.

use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use clarp_core::json::Object;
use clarp_core::org_client::{self, OrgApiRequest, OrgFailure, OrgRefreshResult, OrgUserProfile};

use crate::org::{OrgHttpClient, unreadable};

/// Why a request that needs a session did not go through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrgAccess {
    /// This token is not taken any more.
    Expired,
    /// The organization has ended the sign-in for good, here or from another
    /// device.
    Ended,
    /// It has taken the member out, so that signing in again does not help.
    Removed,
    Failed(String),
}

/// Gets new access, given the access that was refused.
pub type Renew = Arc<dyn Fn(String) -> Renewed + Send + Sync>;
pub type Renewed = Pin<Box<dyn Future<Output = Result<String, OrgAccess>> + Send>>;

#[derive(Clone)]
pub(crate) struct Renewal {
    renew: Renew,
    /// What counts now, in place of the access the client was made with.
    access: Arc<Mutex<String>>,
    /// The access that was got to say what kind of device this is.
    said_with: Arc<Mutex<String>>,
}

fn bearer(access: &str) -> String {
    format!("Bearer {access}")
}

impl OrgHttpClient {
    /// The member this access belongs to.
    pub async fn member(&self) -> Result<OrgUserProfile, OrgAccess> {
        Ok(org_client::parse_user_profile(&self.answer(self.api.me()).await?))
    }

    /// Trades a refresh token, which counts once, for new access.
    pub async fn renew(&self, refresh_token: &str) -> Result<OrgRefreshResult, OrgAccess> {
        let renewed = org_client::parse_refresh(&self.answer(self.api.refresh(refresh_token)).await?);
        if renewed.access_token.trim().is_empty() || renewed.refresh_token.trim().is_empty() {
            return Err(OrgAccess::Failed(unreadable(&"a token is missing")));
        }
        Ok(renewed)
    }

    async fn answer(&self, request: OrgApiRequest) -> Result<Object, OrgAccess> {
        let (status, etag, body) = self.send_raw(request).await.map_err(OrgAccess::Failed)?;
        if matches!(status, 401 | 403) && OrgFailure::read(status, &body).removes_member() {
            return Err(OrgAccess::Removed);
        }
        if status == 401 {
            return Err(if OrgFailure::ends_sign_in(status, &body) { OrgAccess::Ended } else { OrgAccess::Expired });
        }
        let (_, _, answer) = Self::decode_object(status, etag, body).map_err(OrgAccess::Failed)?;
        Ok(answer)
    }

    /// Access lasts an hour. With a way to get more, a request that is refused
    /// for it is sent once more, and a stream goes on.
    pub fn renewing(mut self, renew: Renew) -> Self {
        let access = Arc::new(Mutex::new(self.api.access_token().to_owned()));
        self.renewal = Some(Renewal { renew, access, said_with: Arc::default() });
        self
    }

    /// Gets new access though the old one counts: a session from before this
    /// app said what kind of device it is on says so with a renewal. False
    /// when that has been done, or cannot be.
    pub(crate) async fn say_what_this_is(&self) -> bool {
        let Some(renewal) = &self.renewal else { return false };
        let read = |held: &Mutex<String>| held.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let access = read(&renewal.access);
        if access == read(&renewal.said_with) {
            return false;
        }
        let Ok(access) = (renewal.renew)(access).await else { return false };
        for held in [&renewal.access, &renewal.said_with] {
            access.clone_into(&mut held.lock().unwrap_or_else(PoisonError::into_inner));
        }
        true
    }

    /// Sends a request with the access that counts now, and once more with new
    /// access when the organization refuses that. Every request goes through
    /// here, and none that says something goes where others can read it.
    pub(crate) async fn with_access<T, F>(
        &self,
        mut request: OrgApiRequest,
        send: impl Fn(OrgApiRequest) -> F,
        refused: fn(&T) -> bool,
    ) -> Result<T, String>
    where
        F: Future<Output = Result<T, String>>,
    {
        let secret = |(name, _): &(String, String)| name.eq_ignore_ascii_case("authorization");
        if (request.body.is_some() || request.headers.iter().any(secret)) && !org_client::keeps_secrets(&request.url) {
            // i18n: Organization, an older version of this app joined at an address that is not encrypted, and nothing is sent there any more
            return Err(clarp_core::tr!("Enter the organization’s full address, including https://."));
        }
        // Joining needs no access, and a directory token is another secret.
        let own = bearer(self.api.access_token());
        let carried = request.headers.iter().position(|(_, value)| *value == own);
        let Some((renewal, at)) = self.renewal.as_ref().zip(carried) else { return send(request).await };
        let access = renewal.access.lock().unwrap_or_else(PoisonError::into_inner).clone();
        request.headers[at].1 = bearer(&access);
        let answer = send(request.clone()).await?;
        if !refused(&answer) {
            return Ok(answer);
        }
        match (renewal.renew)(access).await {
            Ok(access) => {
                request.headers[at].1 = bearer(&access);
                *renewal.access.lock().unwrap_or_else(PoisonError::into_inner) = access;
                send(request).await
            }
            Err(OrgAccess::Expired | OrgAccess::Ended | OrgAccess::Removed) => Ok(answer),
            Err(OrgAccess::Failed(error)) => Err(error),
        }
    }
}
