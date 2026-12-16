//! Device tokens in the freedesktop Secret Service (gnome-keyring, KWallet),
//! one item per Host, found by `application` and `server` attributes. Uses a
//! plain session like the C++ client, and treats any unlock or delete prompt
//! as a failure: the app never pops keyring dialogs on its own.

use std::collections::HashMap;

use tokio::runtime::{Handle, Id};
use tokio::sync::Mutex;
use zbus::zvariant::{OwnedObjectPath, Value};
use zbus::Connection;

use super::APPLICATION;

const SERVICE: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE_INTERFACE: &str = "org.freedesktop.Secret.Service";
const COLLECTION_PATH: &str = "/org/freedesktop/secrets/aliases/default";
const COLLECTION_INTERFACE: &str = "org.freedesktop.Secret.Collection";
const ITEM_INTERFACE: &str = "org.freedesktop.Secret.Item";
const LABEL: &str = "Clarp native desktop token";

/// `(session, parameters, value, content type)`, the Secret Service `Secret`.
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

struct Client {
    runtime_id: Id,
    connection: Connection,
    session: OwnedObjectPath,
}

/// One shared session-bus connection and plain Secret Service session for all
/// keyring operations in this process. Serializing through the mutex avoids
/// opening concurrent short-lived D-Bus connections and `OpenSession` calls at
/// startup, which can race against client registration in the Secret Service
/// daemon.
static CLIENT: Mutex<Option<Client>> = Mutex::const_new(None);

fn attributes(server_url: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", APPLICATION), ("server", server_url)])
}

fn is_prompt(path: &OwnedObjectPath) -> bool {
    !path.as_str().is_empty() && path.as_str() != "/"
}

async fn open_session(connection: &Connection) -> zbus::Result<OwnedObjectPath> {
    let reply = connection
        .call_method(Some(SERVICE), SERVICE_PATH, Some(SERVICE_INTERFACE), "OpenSession", &("plain", Value::from("")))
        .await?;
    let (_, session): (zbus::zvariant::OwnedValue, OwnedObjectPath) = reply.body().deserialize()?;
    Ok(session)
}

async fn connect() -> zbus::Result<Client> {
    let runtime_id = Handle::current().id();
    let connection = Connection::session().await?;
    let session = open_session(&connection).await?;
    Ok(Client { runtime_id, connection, session })
}

/// Drops a cached client created on a different Tokio runtime (for instance,
/// an earlier `#[tokio::test]` whose socket-reader task has already stopped).
fn drop_if_stale(slot: &mut Option<Client>) {
    let current = Handle::current().id();
    if slot.as_ref().is_some_and(|client| client.runtime_id != current) {
        *slot = None;
    }
}

async fn search(connection: &Connection, server_url: &str) -> zbus::Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>)> {
    let reply = connection
        .call_method(Some(SERVICE), SERVICE_PATH, Some(SERVICE_INTERFACE), "SearchItems", &(attributes(server_url),))
        .await?;
    reply.body().deserialize()
}

/// The stored token for `server_url`, or an empty string when there is none,
/// the item is locked, or no Secret Service is running.
pub async fn lookup(server_url: &str) -> String {
    match try_lookup(server_url).await {
        Ok(token) => token,
        Err(error) => {
            eprintln!("credentials: lookup for {server_url} failed: {error}");
            String::new()
        }
    }
}

async fn lookup_with(client: &Client, server_url: &str) -> zbus::Result<String> {
    let (unlocked, _) = search(&client.connection, server_url).await?;
    let Some(item) = unlocked.first() else { return Ok(String::new()) };
    let reply = client
        .connection
        .call_method(Some(SERVICE), item.as_str(), Some(ITEM_INTERFACE), "GetSecret", &(&client.session,))
        .await?;
    let (secret,): (Secret,) = reply.body().deserialize()?;
    Ok(String::from_utf8_lossy(&secret.2).trim().to_owned())
}

async fn try_lookup(server_url: &str) -> zbus::Result<String> {
    let mut guard = CLIENT.lock().await;
    drop_if_stale(&mut guard);
    if let Some(client) = guard.as_ref() {
        match lookup_with(client, server_url).await {
            Ok(token) => return Ok(token),
            Err(_) => *guard = None,
        }
    }
    let client = connect().await?;
    let result = lookup_with(&client, server_url).await;
    if result.is_ok() {
        *guard = Some(client);
    }
    result
}

async fn store_with(client: &Client, server_url: &str, token: &str) -> zbus::Result<(OwnedObjectPath, OwnedObjectPath)> {
    let mut properties: HashMap<&str, Value> = HashMap::new();
    properties.insert("org.freedesktop.Secret.Item.Label", Value::from(LABEL));
    properties.insert("org.freedesktop.Secret.Item.Attributes", Value::from(attributes(server_url)));
    let secret: Secret = (client.session.clone(), Vec::new(), token.as_bytes().to_vec(), "text/plain; charset=utf-8".into());
    let reply = client
        .connection
        .call_method(Some(SERVICE), COLLECTION_PATH, Some(COLLECTION_INTERFACE), "CreateItem", &(properties, secret, true))
        .await?;
    reply.body().deserialize()
}

/// Stores (replacing) the token for `server_url`.
pub async fn store(server_url: &str, token: &str) -> Result<(), String> {
    let (item, prompt) = {
        let mut guard = CLIENT.lock().await;
        drop_if_stale(&mut guard);
        let cached = match guard.as_ref() {
            Some(client) => match store_with(client, server_url, token).await {
                Ok(pair) => Some(pair),
                Err(_) => {
                    *guard = None;
                    None
                }
            },
            None => None,
        };
        match cached {
            Some(pair) => pair,
            None => {
                let client = connect().await.map_err(|_| "Secret Service session could not be opened".to_owned())?;
                let res = store_with(&client, server_url, token).await;
                if res.is_ok() {
                    *guard = Some(client);
                }
                res.map_err(|error| error.to_string())?
            }
        }
    };
    if (item.as_str().is_empty() || item.as_str() == "/") && is_prompt(&prompt) {
        return Err("Secret Service requires an unlock prompt".into());
    }
    Ok(())
}

async fn remove_with(client: &Client, server_url: &str) -> zbus::Result<Option<OwnedObjectPath>> {
    let (mut items, locked) = search(&client.connection, server_url).await?;
    items.extend(locked);
    let Some(item) = items.first() else { return Ok(None) };
    let reply = client
        .connection
        .call_method(Some(SERVICE), item.as_str(), Some(ITEM_INTERFACE), "Delete", &())
        .await?;
    let prompt: OwnedObjectPath = reply.body().deserialize()?;
    Ok(Some(prompt))
}

async fn try_remove(server_url: &str) -> zbus::Result<Option<OwnedObjectPath>> {
    let mut guard = CLIENT.lock().await;
    drop_if_stale(&mut guard);
    if let Some(client) = guard.as_ref() {
        match remove_with(client, server_url).await {
            Ok(prompt) => return Ok(prompt),
            Err(_) => *guard = None,
        }
    }
    let client = connect().await?;
    let result = remove_with(&client, server_url).await;
    if result.is_ok() {
        *guard = Some(client);
    }
    result
}

/// Deletes the token for `server_url`; succeeds when there was none.
pub async fn remove(server_url: &str) -> Result<(), String> {
    let prompt = try_remove(server_url).await.map_err(|error| error.to_string())?;
    if prompt.as_ref().is_some_and(is_prompt) {
        return Err("Secret Service requires a delete prompt".into());
    }
    Ok(())
}
