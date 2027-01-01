use super::*;
use std::process::Stdio;
use std::time::Duration;

fn worker_error(_: tokio::task::JoinError) -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Pulse Lab storage unavailable",
    )
}

pub(super) async fn get_pulse_lab(
    State(app): State<App>,
) -> Result<Json<PulseLabResponse>, ApiError> {
    let host = app.clone();
    let mut response = tokio::task::spawn_blocking(move || {
        Json(build_snapshot(
            &app.config.data_dir,
            app.clock.now_ms(),
            true,
        ))
    })
    .await
    .map_err(worker_error)?;
    installed::overlay(&host, &mut response.0).await?;
    Ok(response)
}

pub(super) async fn patch_pulse_lab(
    State(app): State<App>,
    principal: Option<axum::Extension<crate::edge::Principal>>,
    headers: axum::http::HeaderMap,
    Json(req): Json<PatchPulseLabRequest>,
) -> Result<Json<PulseLabResponse>, ApiError> {
    let _guard = app.schedules.plugin_gate.lock().await;
    let mut req = req;
    let had_updates = req.tier.is_some() || !req.tiers.is_empty();
    let owner = principal
        .is_some_and(|axum::Extension(who)| crate::features::plugins::owner(&app, &who, &headers));
    installed::patch(&app, &mut req, owner).await?;
    if !had_updates || req.tier.is_some() || !req.tiers.is_empty() {
        let host = app.clone();
        tokio::task::spawn_blocking(move || {
            apply_patch(&host.config.data_dir, host.clock.now_ms(), req, true)
        })
        .await
        .map_err(worker_error)??;
    }
    get_pulse_lab(State(app.clone())).await
}

pub(super) async fn refresh_pulse_lab_tier(
    State(app): State<App>,
    AxumPath(tier): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let Some(spec) = find_tier_spec(&tier) else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("unknown Pulse Lab tier: {tier}"),
        ));
    };
    let id = spec.dashboard_id;
    if crate::features::plugins::dashboard::managed(&app)
        .await?
        .iter()
        .any(|p| p.id == id)
    {
        let _guard = app.schedules.plugin_gate.lock().await;
        crate::features::plugins::dashboard::configure(&app, id, None).await?;
        return Ok(Json(
            json!({"ok":true,"tier":spec.id,"dashboard_id":id,"status":"queued"}),
        ));
    }
    let data_dir = app.config.data_dir.clone();
    let mut child = tokio::task::spawn_blocking(move || {
        let root = data_dir.join("dashboards");
        let found = clarp_dashboards::find_one(&root, id).ok_or_else(not_installed)?;
        if let Some(cmd) = found.manifest.action_command() {
            let mut action = crate::child::asynchronous("sh");
            action
                .arg("-lc")
                .arg(cmd)
                .current_dir(found.working_dir(&root))
                .env("CLARP_DASHBOARD_ID", id)
                .env("CLARP_ACTION", "refresh_now")
                .env("CLARP_PAYLOAD", "{}")
                .env("CLARP_DATA_DIR", data_dir);
            return Ok(action);
        }
        let unit = systemd_service_unit(id);
        systemd_user_unit_path(&unit).ok_or_else(not_installed)?;
        let mut service = crate::child::asynchronous("systemctl");
        service.args(["--user", "start", "--no-block", &unit]);
        Ok::<_, ApiError>(service)
    })
    .await
    .map_err(worker_error)??;

    // The action dispatches the work. Wait for its receipt, not for the generated briefing.
    // Dashboard output may contain private content, so never echo it in the response.
    child
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let within = Duration::from_secs(10);
    let status = tokio::time::timeout(within, child.status())
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::GATEWAY_TIMEOUT,
                "Pulse refresh was not confirmed in time",
            )
        })?
        .map_err(|e| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                format!("Cannot start Pulse refresh: {e}"),
            )
        })?;
    if !status.success() {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("Pulse refresh failed ({status})"),
        ));
    }
    Ok(Json(json!({
        "ok": true, "tier": spec.id, "dashboard_id": id, "status": "running",
    })))
}
