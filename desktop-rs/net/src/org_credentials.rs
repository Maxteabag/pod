//! Where an organization's session is kept on this computer: one entry for
//! each secret, under a name that holds its ID and its address.

use clarp_core::org_client::{OrgConnection, org_credential_key};

use crate::credentials::Backend;

const ACCESS: &str = "accessToken";
const REFRESH: &str = "refreshToken";
const SCIM: &str = "scimToken";

/// Stores what the connection holds, and removes what it no longer does.
pub async fn store(backend: &Backend, connection: &OrgConnection) -> Result<(), String> {
    let key = connection.key();
    let mut result = Ok(());
    // A refresh token counts once. If only one entry is written before the
    // app goes away, it has to be that one.
    for (name, secret) in [
        (REFRESH, &connection.refresh_token),
        (ACCESS, &connection.access_token),
        (SCIM, &connection.scim_token),
    ] {
        let name = key.credential(name);
        if secret.is_empty() {
            let _ = backend.remove(&name).await;
        } else if let Err(error) = backend.store(&name, secret).await {
            result = Err(error);
        }
    }
    result
}

/// Fills in the secrets of a connection. False when there are none.
///
/// An older version kept them in one entry for the address. This one removes
/// that entry, so when it is there, the older version was used since.
pub async fn load(backend: &Backend, connection: &mut OrgConnection) -> bool {
    let older = org_credential_key(&connection.base_url);
    if connection.apply_secrets_json(&backend.lookup(&older).await) && connection.has_secrets() {
        if store(backend, connection).await.is_ok() && backend.remove(&older).await.is_err() {
            let _ = backend.store(&older, "{}").await;
        }
        return true;
    }
    if !connection.is_member() {
        // Nobody is signed in here: what the store still has is over.
        return false;
    }
    let key = connection.key();
    let names = [ACCESS, REFRESH, SCIM].map(|name| key.credential(name));
    let [access, refresh, scim] = &names;
    let found = tokio::join!(backend.lookup(access), backend.lookup(refresh), backend.lookup(scim));
    (connection.access_token, connection.refresh_token, connection.scim_token) = found;
    connection.has_secrets()
}

/// Forgets a session that its organization has ended. Another copy of the app
/// may have signed in again since, and that one stays.
pub async fn remove_ended(backend: &Backend, ended: &OrgConnection) {
    let mut kept = ended.clone();
    if load(backend, &mut kept).await && kept.refresh_token == ended.refresh_token {
        remove(backend, ended).await;
    }
}

/// Forgets the session of a connection, also one from an older version.
pub async fn remove(backend: &Backend, connection: &OrgConnection) {
    let key = connection.key();
    for name in [REFRESH, ACCESS, SCIM] {
        let _ = backend.remove(&key.credential(name)).await;
    }
    let _ = backend.remove(&org_credential_key(&connection.base_url)).await;
}
