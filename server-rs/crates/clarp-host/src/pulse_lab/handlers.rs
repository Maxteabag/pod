use super::*;
use crate::features::plugins::dashboard as installed;

pub(super) async fn get_pulse_lab(State(app): State<App>) -> Response {
    let mut snapshot = build_snapshot(&app.config.data_dir, app.clock.now_ms(), true);
    if let Ok(managed) = installed::managed(&app).await {
        for (id, enabled, interval) in managed {
            if let Some(tier) = snapshot.tiers.iter_mut().find(|t| t.dashboard_id == id) {
                tier.enabled = enabled;
                tier.interval_mins = u32::try_from(interval.div_ceil(60)).unwrap_or(u32::MAX);
                tier.status = if enabled { "ready" } else { "disabled" }.to_owned();
            }
        }
    }
    Json(snapshot).into_response()
}

pub(super) async fn patch_pulse_lab(
    State(app): State<App>,
    Json(req): Json<PatchPulseLabRequest>,
) -> Result<Json<PulseLabResponse>, ApiError> {
    let _guard = app.schedules.plugin_gate.lock().await;
    let managed = installed::managed(&app).await?;
    if req
        .tier
        .iter()
        .chain(req.tiers.keys())
        .filter_map(|key| find_tier_spec(key))
        .any(|spec| managed.iter().any(|(id, _, _)| id == spec.dashboard_id))
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Use Functions to change this installed dashboard",
        ));
    }
    let snapshot = apply_patch(&app.config.data_dir, app.clock.now_ms(), req, true)?;
    Ok(Json(snapshot))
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

    if installed::managed(&app)
        .await?
        .iter()
        .any(|(id, _, _)| id == spec.dashboard_id)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Use the installed dashboard to refresh this briefing",
        ));
    }
    let data_dir = app.config.data_dir.clone();
    let dashboard_id = spec.dashboard_id.to_string();
    let root = data_dir.join("dashboards");

    if let Some(found) = clarp_dashboards::find_one(&root, &dashboard_id)
        && let Some(cmd) = found.manifest.action_command().map(ToOwned::to_owned)
    {
        let cwd = found.working_dir(&root);
        let dash_id = dashboard_id.clone();
        let data_dir_str = data_dir.to_string_lossy().to_string();
        tokio::spawn(async move {
            let mut child = crate::child::asynchronous("sh");
            child
                .arg("-lc")
                .arg(&cmd)
                .current_dir(&cwd)
                .env("CLARP_DASHBOARD_ID", &dash_id)
                .env("CLARP_ACTION", "refresh_now")
                .env("CLARP_PAYLOAD", "{}")
                .env("CLARP_DATA_DIR", &data_dir_str);
            let _ = child.output().await;
        });
    } else {
        let unit = systemd_service_unit(&dashboard_id);
        if systemd_user_unit_path(&unit).is_some() {
            tokio::spawn(async move {
                let mut child = crate::child::asynchronous("systemctl");
                child.args(["--user", "start", "--no-block", &unit]);
                let _ = child.status().await;
            });
        }
    }

    Ok(Json(json!({
        "ok": true,
        "tier": spec.id,
        "dashboard_id": spec.dashboard_id,
        "status": "running",
    })))
}
