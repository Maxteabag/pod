use super::*;

pub(super) async fn get_pulse_lab(State(app): State<App>) -> Response {
    let snapshot = build_snapshot(&app.config.data_dir, app.clock.now_ms(), true);
    Json(snapshot).into_response()
}

pub(super) async fn patch_pulse_lab(
    State(app): State<App>,
    Json(req): Json<PatchPulseLabRequest>,
) -> Result<Json<PulseLabResponse>, ApiError> {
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
