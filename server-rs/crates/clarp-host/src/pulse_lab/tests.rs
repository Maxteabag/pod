use super::*;

fn test_router(data_dir: PathBuf, now_ms: i64) -> Router {
    let dir_get = data_dir.clone();
    let dir_patch = data_dir.clone();
    let dir_refresh = data_dir;
    Router::new()
        .route(
            "/pulse-lab",
            get(move || {
                let d = dir_get.clone();
                async move { Json(build_snapshot(&d, now_ms, false)) }
            })
            .patch(move |Json(req): Json<PatchPulseLabRequest>| {
                let d = dir_patch.clone();
                async move { apply_patch(&d, now_ms, req, false).map(Json) }
            }),
        )
        .route(
            "/pulse-lab/{tier}/refresh",
            post(move |AxumPath(tier): AxumPath<String>| {
                let _d = dir_refresh.clone();
                async move {
                    let Some(spec) = find_tier_spec(&tier) else {
                        return Err(ApiError::new(
                            StatusCode::NOT_FOUND,
                            format!("unknown Pulse Lab tier: {tier}"),
                        ));
                    };
                    Ok(Json(json!({
                        "ok": true,
                        "tier": spec.id,
                        "dashboard_id": spec.dashboard_id,
                        "status": "running",
                    })))
                }
            }),
        )
}

use axum::body::Body;
use axum::http::Request;
use tower::ServiceExt;

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "clarp-pulse-lab-test-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn every_tier_carries_the_lab_flask() {
    let snapshot = build_snapshot(&temp_dir("icons"), 0, false);
    assert_eq!(snapshot.tiers.len(), 4);
    for tier in snapshot.tiers {
        assert_eq!(tier.icon, "flask", "{}", tier.id);
    }
}

#[test]
fn fresh_install_defaults_all_four_tiers_to_disabled() {
    let dir = temp_dir("fresh");
    let snap = build_snapshot(&dir, 1_800_000_000_000, false);
    assert_eq!(snap.tiers.len(), 4);
    assert!(snap.usage_warning.contains("off until you turn it on"));
    for text in snap
        .tiers
        .iter()
        .flat_map(|tier| [&tier.description, &tier.how_it_works])
        .chain([&snap.usage_warning])
    {
        let lower = text.to_lowercase();
        for jargon in [
            "map-reduce",
            "pod_ui",
            "primitive",
            "frontier",
            "raw-compute",
            "lossless",
        ] {
            assert!(!lower.contains(jargon), "{jargon} in {text}");
        }
    }
    let ids: Vec<&str> = snap.tiers.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, vec!["pulse", "dynamic", "fluid", "fantasy"]);
    for tier in &snap.tiers {
        assert!(!tier.enabled, "tier {} should default OFF", tier.id);
        assert_eq!(tier.status, "disabled");
        assert_eq!(tier.tokens_24h, 0);
    }
    assert_eq!(snap.tiers[0].usage_tier, "moderate");
    assert_eq!(snap.tiers[1].usage_tier, "high");
    assert_eq!(snap.tiers[2].usage_tier, "high");
    assert_eq!(snap.tiers[3].usage_tier, "very_high");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn patch_toggles_tier_persists_and_rejects_weak_models() {
    let dir = temp_dir("patch");
    let now = 1_800_000_000_000;

    // Toggle dynamic ON with frontier model
    let snap = apply_patch(
        &dir,
        now,
        PatchPulseLabRequest {
            tier: Some("dynamic".into()),
            enabled: Some(true),
            interval_mins: Some(25),
            backend: Some("agy".into()),
            model: Some("gemini-4-neon".into()),
            ..Default::default()
        },
        false,
    )
    .unwrap();
    let dyn_tier = snap.tiers.iter().find(|t| t.id == "dynamic").unwrap();
    assert!(dyn_tier.enabled);
    assert_eq!(dyn_tier.interval_mins, 25);
    assert_eq!(dyn_tier.backend, "agy");
    assert_eq!(dyn_tier.model, "gemini-4-neon");
    assert_eq!(dyn_tier.status, "ready");

    // Reload from disk verifies persistence
    let reloaded = build_snapshot(&dir, now, false);
    let dyn_reloaded = reloaded.tiers.iter().find(|t| t.id == "dynamic").unwrap();
    assert!(dyn_reloaded.enabled);
    assert_eq!(dyn_reloaded.interval_mins, 25);

    // Weak models must be rejected
    for weak in [
        "gemini-2.5-flash",
        "gemini-2.5-flash-lite",
        "gpt-4o-mini",
        "gpt-5-nano",
        "claude-3-5-haiku",
    ] {
        let err = apply_patch(
            &dir,
            now,
            PatchPulseLabRequest {
                tier: Some("pulse".into()),
                model: Some(weak.into()),
                ..Default::default()
            },
            false,
        )
        .unwrap_err();
        assert_eq!(err.status(), StatusCode::BAD_REQUEST, "weak model {weak}");
    }

    // Toggle OFF
    let off = apply_patch(
        &dir,
        now,
        PatchPulseLabRequest {
            tier: Some("dynamic".into()),
            enabled: Some(false),
            ..Default::default()
        },
        false,
    )
    .unwrap();
    let dyn_off = off.tiers.iter().find(|t| t.id == "dynamic").unwrap();
    assert!(!dyn_off.enabled);
    assert_eq!(dyn_off.status, "disabled");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reads_live_telemetry_from_cache_and_refresh_state_files() {
    let dir = temp_dir("telemetry");
    let now = 1_800_000_000_000;

    // Dynamic Pulse style: windows.24h.usage + refresh-state.json
    let dyn_dir = dir.join("dashboards").join("dynamic-pulse");
    std::fs::create_dir_all(&dyn_dir).unwrap();
    std::fs::write(
        dyn_dir.join("refresh-state.json"),
        json!({
            "status": "idle",
            "last_success_ms": now - 60_000,
            "model": "gemini-4-neon"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        dyn_dir.join("dynamic-pulse-cache.json"),
        json!({
            "updated_at_ms": now - 60_000,
            "model": "gemini-4-neon",
            "windows": {
                "24h": {
                    "elapsed_ms": 373296,
                    "usage": {
                        "input_tokens": 722927,
                        "thought_tokens": 65316,
                        "output_tokens": 126797
                    }
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    // Fantasy Pulse style: refresh-state.json has usage directly
    let fan_dir = dir.join("dashboards").join("fantasy-pulse");
    std::fs::create_dir_all(&fan_dir).unwrap();
    std::fs::write(
        fan_dir.join("refresh-state.json"),
        json!({
            "status": "ok",
            "finished_at_ms": now - 120_000,
            "elapsed_ms": 240560,
            "model": "gemini-4-neon",
            "usage": {
                "input_tokens": 95218,
                "output_tokens": 29067,
                "thinking_tokens": 7165,
                "total_tokens": 124285
            }
        })
        .to_string(),
    )
    .unwrap();

    let snap = build_snapshot(&dir, now, false);
    let dyn_tier = snap.tiers.iter().find(|t| t.id == "dynamic").unwrap();
    assert_eq!(dyn_tier.last_run_at_ms, Some(now - 60_000));
    assert_eq!(dyn_tier.last_duration_ms, Some(373_296));
    assert_eq!(dyn_tier.last_input_tokens, Some(722_927));
    assert_eq!(dyn_tier.last_output_tokens, Some(126_797));
    assert_eq!(dyn_tier.last_thinking_tokens, Some(65_316));
    assert_eq!(dyn_tier.tokens_24h, 722_927 + 126_797 + 65_316);
    assert_eq!(dyn_tier.model, "gemini-4-neon");

    let fan_tier = snap.tiers.iter().find(|t| t.id == "fantasy").unwrap();
    assert_eq!(fan_tier.last_run_at_ms, Some(now - 120_000));
    assert_eq!(fan_tier.last_duration_ms, Some(240_560));
    assert_eq!(fan_tier.last_input_tokens, Some(95_218));
    assert_eq!(fan_tier.last_output_tokens, Some(29_067));
    assert_eq!(fan_tier.last_thinking_tokens, Some(7_165));
    assert_eq!(fan_tier.tokens_24h, 95_218 + 29_067 + 7_165);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn http_routes_get_patch_and_refresh_work_end_to_end() {
    let dir = temp_dir("http");
    let app = test_router(dir.clone(), 1_800_000_000_000);

    // GET /pulse-lab defaults all OFF
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/pulse-lab")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: PulseLabResponse = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body.tiers.len(), 4);
    assert!(body.tiers.iter().all(|t| !t.enabled));

    // PATCH /pulse-lab toggles pulse ON
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/pulse-lab")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "tier": "pulse",
                        "enabled": true,
                        "interval_mins": 15,
                        "model": "gemini-4-neon"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let updated: PulseLabResponse = serde_json::from_slice(&bytes).unwrap();
    assert!(updated.tiers[0].enabled);

    // PATCH /pulse-lab rejects weak model with 400
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/pulse-lab")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "tier": "fluid",
                        "model": "gemini-2.5-flash"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    // POST /pulse-lab/pulse/refresh returns 200 running
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/pulse-lab/pulse/refresh")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["tier"], "pulse");
    assert_eq!(payload["status"], "running");

    // POST /pulse-lab/nope/refresh returns 404
    let res = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/pulse-lab/nope/refresh")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    let _ = std::fs::remove_dir_all(&dir);
}
