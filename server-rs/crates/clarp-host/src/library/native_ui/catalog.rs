//! Use only this Host's configured Org and its existing membership. A catalog
//! entry can never supply a URL, bearer or Host program.
use super::*;
use std::time::Duration;

fn connection(app: &App) -> Option<(String, String)> {
    let base = crate::org::org_base(app.config.org_url.as_deref()?)?;
    let token = crate::org::host_token()?;
    Some((base, token))
}

pub(crate) fn connected(app: &App) -> bool {
    connection(app).is_some()
}

fn gateway() -> ApiError {
    refused(
        StatusCode::BAD_GATEWAY,
        "Org catalog unavailable or invalid",
    )
}

async fn request(app: &App, id: &str, put: Option<Value>) -> Result<Value, ApiError> {
    let (base, token) =
        connection(app).ok_or_else(|| refused(StatusCode::CONFLICT, "Org is not connected"))?;
    check_id(id)?;
    http(format!("{base}/v1/org/artifact-types/{id}"), token, put).await
}

/// Capability reads are optional and never expose the membership response.
pub(crate) async fn can_publish(app: &App) -> bool {
    let Some((base, token)) = connection(app) else {
        return false;
    };
    http(format!("{base}/v1/me"), token, None)
        .await
        .is_ok_and(|me| matches!(me["role"].as_str(), Some("org_owner" | "org_admin")))
}

async fn http(url: String, token: String, put: Option<Value>) -> Result<Value, ApiError> {
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .max_redirects(0)
            .http_status_as_error(false)
            .proxy(None)
            .build()
            .into();
        let auth = format!("Bearer {token}");
        let mut response = match put {
            Some(body) => agent
                .put(&url)
                .header("Authorization", &auth)
                .send_json(body),
            None => agent.get(&url).header("Authorization", &auth).call(),
        }
        .map_err(|_| gateway())?;
        match response.status().as_u16() {
            200..=299 => {}
            401 | 403 => {
                return Err(refused(
                    StatusCode::FORBIDDEN,
                    "Org catalog permission denied",
                ));
            }
            404 => {
                return Err(refused(
                    StatusCode::NOT_FOUND,
                    "Org type or catalog not found",
                ));
            }
            400 | 409 | 422 => return Err(refused(StatusCode::CONFLICT, "Org refused this type")),
            _ => return Err(gateway()),
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(ui::CATALOG_PAGE_BYTES as u64)
            .read_to_vec()
            .map_err(|_| gateway())?;
        serde_json::from_slice(&bytes).map_err(|_| gateway())
    })
    .await
    .map_err(|_| gateway())?
}

fn entry(row: &Value, id: &str) -> Result<Definition, ApiError> {
    if row["type_id"] != id {
        return Err(gateway());
    }
    Definition::from_catalog(id, &row["spec"]).map_err(|_| gateway())
}

pub(crate) async fn list(app: &App) -> Result<Value, ApiError> {
    let (base, token) =
        connection(app).ok_or_else(|| refused(StatusCode::CONFLICT, "Org is not connected"))?;
    let catalog = format!("{base}/v1/org/artifact-types");
    let mut after = String::new();
    let mut types = Vec::new();
    let mut incompatible = Vec::new();
    loop {
        let url = if after.is_empty() {
            catalog.clone()
        } else {
            format!("{catalog}?after={after}")
        };
        let rows = http(url, token.clone(), None).await?;
        let mut last = "";
        for row in rows["artifact_types"].as_array().ok_or_else(gateway)? {
            let id = row["type_id"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or_else(gateway)?;
            last = last.max(id);
            let Ok(def) = entry(row, id) else {
                incompatible.push(id.to_owned());
                continue;
            };
            types.push(json!({"type_id":id,"source":"org","spec":def}));
        }
        if let Some(bad) = rows.get("incompatible") {
            for value in bad.as_array().ok_or_else(gateway)? {
                let id = value.as_str().ok_or_else(gateway)?;
                last = last.max(id);
                incompatible.push(id.to_owned());
            }
        }
        let Some(next) = rows.get("next_after") else {
            break;
        };
        let next = next.as_str().ok_or_else(gateway)?;
        // Follow only an increasing local identifier. The server never
        // controls the origin, path or credentials of the next request.
        if !is_valid_slug(next) || next != last || next <= after.as_str() {
            return Err(gateway());
        }
        after = next.to_owned();
    }
    Ok(
        json!({"org_connected":true,"count":types.len(),"artifact_types":types,"incompatible":incompatible}),
    )
}

pub(super) async fn fetch(app: &App, id: &str) -> Result<Definition, ApiError> {
    entry(&request(app, id, None).await?, id)
}

pub(crate) async fn share(
    app: &App,
    id: &str,
    validate_only: bool,
    expected: Option<&str>,
) -> Result<Value, ApiError> {
    let local = local_type(app, id).await?;
    let digest = local.portable_digest();
    if expected.is_some_and(|value| value != digest) {
        return Err(refused(
            StatusCode::CONFLICT,
            "saved template changed, review it again",
        ));
    }
    let portable = local.portable();
    // Validate locally before any network I/O, even with --validate-only.
    Definition::from_catalog(id, &json!(portable)).map_err(invalid)?;
    if validate_only {
        return Ok(
            json!({"valid":true,"type_id":id,"spec":portable,"portable_digest":digest,"org_connected":connected(app)}),
        );
    }
    let saved = request(app, id, Some(json!(portable))).await?;
    if entry(&saved, id)? != portable || fetch(app, id).await? != portable {
        return Err(gateway());
    }
    Ok(
        json!({"type_id":id,"source":"org","spec":portable,"portable_digest":digest,"verified":true,
        "local_hooks_omitted":local.command.is_some()||local.action_command.is_some()}),
    )
}
