//! Tells an organization that somebody has signed out here.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clarp_core::org_client::{Goodbye, OrgFailure, OrgRefreshResult};

use crate::credentials::Backend;
use crate::org::OrgHttpClient;
use crate::org_access::OrgAccess;
use crate::org_people::Answer;

const LONGEST_REST: Duration = Duration::from_secs(10 * 60);

/// Ends the sign-in there, and goes on until the organization has answered or
/// has forgotten it by itself. `rest` is how long it waits after the first time
/// without an answer, and each time it waits twice as long. Without `tokens`
/// it takes those in the `store`; afterwards none are left there.
pub async fn say_goodbye(goodbye: &Goodbye, tokens: Option<OrgRefreshResult>, store: Option<&Backend>, mut rest: Duration) {
    let tokens = match (tokens, store) {
        (None, Some(store)) => kept(goodbye, store).await,
        (tokens, _) => tokens,
    };
    let Some(mut tokens) = tokens else { return };
    while let Err(failure) = say_once(goodbye, &mut tokens, store).await {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        if failure.is_decided() || goodbye.is_over(now.as_millis() as i64) {
            break;
        }
        tokio::time::sleep(rest).await;
        rest = (rest * 2).min(LONGEST_REST);
    }
    if let Some(store) = store {
        let _ = store.remove(&goodbye.credential()).await;
    }
}

async fn kept(goodbye: &Goodbye, store: &Backend) -> Option<OrgRefreshResult> {
    Goodbye::unseal(&store.lookup(&goodbye.credential()).await)
}

async fn say_once(goodbye: &Goodbye, tokens: &mut OrgRefreshResult, store: Option<&Backend>) -> Answer<()> {
    let client = |access: &str| OrgHttpClient::new(goodbye.org.origin.as_str(), access);
    // To renew what this takes is the app's own doing, whoever signed out.
    let whose = |client: OrgHttpClient| match &goodbye.by {
        Some((agent, turn)) => client.signed(agent, *turn),
        None => client,
    };
    let answer = whose(client(&tokens.access_token)).sign_out_device(&goodbye.device, false).await;
    if answer != Err(OrgFailure::SignedOut) {
        return answer;
    }
    // Access lasts an hour, and nobody else is left to renew it. What that
    // takes counts once: shown again after it was used, it would end this
    // sign-in as a stolen one, and the person's computers with it. Another
    // copy of the app may have used it.
    if let Some(store) = store {
        match kept(goodbye, store).await {
            Some(newest) => *tokens = newest,
            None => return answer,
        }
    }
    match client("").renew(&tokens.refresh_token).await {
        Ok(renewed) => {
            *tokens = renewed;
            if let Some(store) = store
                && let Err(error) = store.store(&goodbye.credential(), &Goodbye::seal(tokens)).await
            {
                eprintln!("Organization: the end of a sign-in could not be stored: {error}");
            }
            whose(client(&tokens.access_token)).sign_out_device(&goodbye.device, false).await
        }
        Err(OrgAccess::Failed(_)) => Err(OrgFailure::Unreachable),
        Err(OrgAccess::Expired | OrgAccess::Ended | OrgAccess::Removed) => answer,
    }
}
