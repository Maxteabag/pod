//! What a change of the connectors opens for the agents of everybody who signs in there. They send to one
//! what they work on, and do what comes back, and its issuer says where people sign in.
use org_core::act_cards::{address, listed, quoted, since, whole};
use org_core::ApiError;
use pod_oauth::ConnectorConfig;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};

/// The question to whoever makes this change, and the same in parts. `None`: it opens nothing.
///
/// With `addresses` another address or issuer counts too, and otherwise only that people are asked about
/// less before something is written there. `policy_of` is the connector of which only that is changed.
pub(super) fn opened(
    db: &Connection,
    policy_of: Option<&str>,
    body: &[u8],
    addresses: bool,
) -> Result<Option<(String, Value)>, ApiError> {
    let said: Value = serde_json::from_slice(body).unwrap_or_default();
    let all: Vec<&Value> = match said["connectors"].as_array() {
        Some(all) => all.iter().collect(),
        None => vec![&said],
    };
    let (mut asks, mut about) = (Vec::new(), Vec::new());
    for one in all {
        let Some(id) = policy_of.or_else(|| one["id"].as_str()) else {
            continue;
        };
        let before = stored(db, id)?;
        let now = match policy_of {
            Some(_) => before.clone().map(|before| ConnectorConfig {
                require_approval_for_writes: one["require_approval_for_writes"] != false,
                ..before
            }),
            None => serde_json::from_value(one.clone()).ok(),
        };
        // The broker refuses what is no connector, and one that is not there.
        let Some(now) = now else { continue };
        let before = before.as_ref();
        let moves = before.is_none_or(|old| (&old.url, &old.issuer) != (&now.url, &now.issuer));
        if unasked(&now, before).is_none() && !(moves && addresses) {
            continue;
        }
        // At another address all of it is new.
        let may = unasked(&now, before.filter(|_| !moves));
        let from = if moves { "" } else { "from now on " };
        let may = may.map(|may| format!(", and {from}let them {may} there without asking"));
        let leads = since(leads(&now), before.map(leads));
        asks.push(format!("{} {leads}{}", quoted(id), may.unwrap_or_default()));
        about.push(json!({
            "id": id,
            "url": now.url,
            "issuer": now.issuer,
            "require_approval_for_writes": now.require_approval_for_writes,
            "read_only_tools": now.read_only_tools,
            "previous_url": before.map(|old| &old.url),
            "previous_issuer": before.map(|old| &old.issuer),
            "previous_require_approval_for_writes": before.map(|old| old.require_approval_for_writes),
            "previous_read_only_tools": before.map(|old| &old.read_only_tools),
        }));
    }
    if asks.is_empty() {
        return Ok(None);
    }
    let asks = asks.join("; ");
    let question = format!("Let everybody's agents use this connector: {asks}?");
    Ok(Some((question, json!({ "connectors": about }))))
}

fn stored(db: &Connection, id: &str) -> Result<Option<ConnectorConfig>, ApiError> {
    let sql = "SELECT config FROM connector_catalog WHERE id = ?1";
    let config: Option<String> = db.query_row(sql, [id], |row| row.get(0)).optional()?;
    Ok(config
        .map(|config| serde_json::from_str(&config))
        .transpose()?)
}

fn leads(connector: &ConnectorConfig) -> String {
    let sign_in = connector.issuer.as_deref().map(address);
    let sign_in = sign_in.map(|at| format!(" with the sign-in of {at}"));
    format!(
        "at {}{}",
        address(&connector.url),
        sign_in.unwrap_or_default()
    )
}

/// What agents do there now without asking, and did not before. At a new one they ask about all of it.
fn unasked(now: &ConnectorConfig, before: Option<&ConnectorConfig>) -> Option<String> {
    if before.is_some_and(|old| !old.require_approval_for_writes) {
        return None;
    }
    if !now.require_approval_for_writes {
        return Some("write".to_string());
    }
    let is_known = |tool: &&String| before.is_some_and(|old| old.read_only_tools.contains(tool));
    let more = now.read_only_tools.iter().filter(|tool| !is_known(tool));
    let more = listed("tool", more.map(|tool| whole(tool)).collect())?;
    Some(format!("use {more}"))
}
