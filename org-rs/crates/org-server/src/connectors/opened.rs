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
/// less before something is written there. `id` is the connector that the route names.
pub(super) fn opened(
    db: &Connection,
    change: &str,
    id: &str,
    body: &[u8],
    addresses: bool,
) -> Result<Option<(String, Value)>, ApiError> {
    let (mut asks, mut about) = (Vec::new(), Vec::new());
    for now in changed(db, change, id, body)? {
        let before = stored(db, &now.id)?;
        let before = before.as_ref();
        let moves = before.is_none_or(|old| (&old.url, &old.issuer) != (&now.url, &now.issuer));
        // At another address all of it is new.
        let may = unasked(&now, before.filter(|_| !moves));
        if may.is_none() && !(moves && addresses) {
            continue;
        }
        let from = if moves { "" } else { "from now on " };
        let may = may.map(|may| format!(", and {from}let them {may}"));
        let (id, leads) = (quoted(&now.id), since(leads(&now), before.map(leads)));
        asks.push(format!("{id} {leads}{}", may.unwrap_or_default()));
        about.push(json!({
            "id": now.id,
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

/// The connectors as they are to be. The route says what the broker reads of the request, and only
/// that is read here. What it refuses is left out.
fn changed(
    db: &Connection,
    change: &str,
    id: &str,
    body: &[u8],
) -> Result<Vec<ConnectorConfig>, ApiError> {
    let said: Value = serde_json::from_slice(body).unwrap_or_default();
    let read = |one: &Value| serde_json::from_value(one.clone()).ok();
    Ok(match change {
        "connector.update" => read(&said).into_iter().collect(),
        "connector.apply" => {
            let all = said["connectors"].as_array().into_iter().flatten();
            all.filter_map(read).collect()
        }
        "connector.policy" => {
            let asks = said["require_approval_for_writes"] != false;
            let with = |old: ConnectorConfig| ConnectorConfig {
                require_approval_for_writes: asks,
                ..old
            };
            stored(db, id)?.map(with).into_iter().collect()
        }
        _ => Vec::new(),
    })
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
/// A tool that is named for that stays named, so it counts also while they ask about nothing.
fn unasked(now: &ConnectorConfig, before: Option<&ConnectorConfig>) -> Option<String> {
    let asks = now.require_approval_for_writes;
    let asked = before.is_none_or(|old| old.require_approval_for_writes);
    let writes = (asked && !asks).then(|| "write there without asking".to_string());
    let is_known = |tool: &&String| before.is_some_and(|old| old.read_only_tools.contains(tool));
    let more = now.read_only_tools.iter().filter(|tool| !is_known(tool));
    let more = listed("tool", more.map(|tool| whole(tool)).collect());
    let more = more.map(|more| match asks {
        true => format!("use {more} there without asking"),
        false => format!("use {more} there without asking, also when they have to ask there again"),
    });
    let all = [writes, more].into_iter().flatten().collect::<Vec<_>>();
    (!all.is_empty()).then(|| all.join(", and "))
}
