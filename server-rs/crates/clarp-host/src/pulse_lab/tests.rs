use super::*;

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
    for name in [
        "pulse-briefing",
        "dynamic-pulse",
        "fluid-pulse",
        "fantasy-pulse",
    ] {
        let dash = dir.join("dashboards").join(name);
        std::fs::create_dir_all(&dash).unwrap();
        std::fs::write(dash.join("dashboard.json"), r#"{"action_command":"true"}"#).unwrap();
    }
    dir
}

#[test]
fn every_tier_carries_the_lab_flask() {
    let dir = temp_dir("icons");
    let snapshot = build_snapshot(&dir, 0, false);
    assert_eq!(snapshot.tiers.len(), 4);
    for tier in snapshot.tiers {
        assert_eq!(tier.icon, "flask", "{}", tier.id);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn installed_tiers_default_to_disabled() {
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
    assert_eq!(dyn_tier.tokens_24h, 722_927 + 126_797);
    assert_eq!(dyn_tier.model, "gemini-4-neon");

    let fan_tier = snap.tiers.iter().find(|t| t.id == "fantasy").unwrap();
    assert_eq!(fan_tier.last_run_at_ms, Some(now - 120_000));
    assert_eq!(fan_tier.last_duration_ms, Some(240_560));
    assert_eq!(fan_tier.last_input_tokens, Some(95_218));
    assert_eq!(fan_tier.last_output_tokens, Some(29_067));
    assert_eq!(fan_tier.last_thinking_tokens, Some(7_165));
    assert_eq!(fan_tier.tokens_24h, 124_285);

    // A cache from a previous run cannot supply the total of a newer result.
    std::fs::write(dyn_dir.join("refresh-state.json"),json!({"last_success_ms":now-1,"usage":{"input_tokens":10,"output_tokens":5,"thought_tokens":3}}).to_string()).unwrap();
    std::fs::write(
        dyn_dir.join("dynamic-pulse-cache.json"),
        json!({"updated_at_ms":now-2000,"usage":{"total_tokens":510}}).to_string(),
    )
    .unwrap();
    assert_eq!(
        read_live_telemetry(&dir, "dynamic-pulse", now).tokens_24h,
        15
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn portable_pulse_lists_only_installed_actions_and_checks_exit_status() {
    let place = crate::unkept::at_the_port::place("pulse-actions");
    let state = place.app().await;
    let dir = &state.config.data_dir;
    assert!(build_snapshot(dir, 0, false).tiers.is_empty());
    let dash = dir.join("dashboards/dynamic-pulse");
    std::fs::create_dir_all(&dash).unwrap();
    let app = routes().with_state(state.clone());
    for (cmd, expected) in [
        ("exit 7", StatusCode::BAD_GATEWAY),
        (
            "test \"$CLARP_ACTION\" = refresh_now && touch started",
            StatusCode::OK,
        ),
    ] {
        std::fs::write(
            dash.join("dashboard.json"),
            json!({"action_command":cmd}).to_string(),
        )
        .unwrap();
        let snapshot = build_snapshot(dir, 0, false);
        assert_eq!(snapshot.tiers.len(), 1);
        assert_eq!(snapshot.tiers[0].id, "dynamic");
        let response = app
            .clone()
            .oneshot(
                Request::post("/pulse-lab/dynamic/refresh")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    assert!(dash.join("started").is_file());
}

#[tokio::test]
async fn portable_pulse_missing_dashboard_does_not_acknowledge_refresh() {
    let place = crate::unkept::at_the_port::place("pulse-absent");
    let state = place.app().await;
    let response = routes()
        .with_state(state.clone())
        .oneshot(
            Request::post("/pulse-lab/fluid/refresh")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let dir = state.config.data_dir.clone();
    let response = routes()
        .with_state(state)
        .oneshot(
            Request::patch("/pulse-lab")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"tier":"fluid","enabled":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(!store_path(&dir).exists());
}

#[tokio::test]
async fn portable_pulse_all_installed_tiers_dispatch_in_their_own_directory() {
    let place = crate::unkept::at_the_port::place("pulse-four");
    let state = place.app().await;
    let root = state.config.data_dir.join("dashboards");
    let app = routes().with_state(state);
    let dashboards = [
        ("pulse", "pulse-briefing"),
        ("dynamic", "dynamic-pulse"),
        ("fluid", "fluid-pulse"),
        ("fantasy", "fantasy-pulse"),
    ];
    for (_, id) in dashboards {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("dashboard.json"),
            json!({"action_command":"sh ./refresh"}).to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join("refresh"),
            r#"test "$CLARP_ACTION" = refresh_now &&
            test "$CLARP_PAYLOAD" = '{}' &&
            test "$PWD" = "$CLARP_DATA_DIR/dashboards/$CLARP_DASHBOARD_ID" &&
            echo "$CLARP_DASHBOARD_ID" > dispatched"#,
        )
        .unwrap();
    }
    let response = app
        .clone()
        .oneshot(Request::get("/pulse-lab").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let snapshot: PulseLabResponse = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(snapshot.tiers.len(), dashboards.len());
    for (tier, id) in dashboards {
        let response = app
            .clone()
            .oneshot(
                Request::post(format!("/pulse-lab/{tier}/refresh"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let payload: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(payload["status"], "running");
        assert_eq!(payload["dashboard_id"], id);
        assert_eq!(
            std::fs::read_to_string(root.join(id).join("dispatched"))
                .unwrap()
                .trim(),
            id
        );
    }
}
