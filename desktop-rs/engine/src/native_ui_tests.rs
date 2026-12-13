use super::*;
use crate::Config;
use clarp_core::settings::Settings;
use clarp_net::SseSignal;

fn engine() -> Engine {
    Engine::new(
        Config {
            base_url: "http://127.0.0.1:1".into(),
            token: String::new(),
            settings: Settings::in_memory(),
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: None,
        },
        || {},
    )
    .unwrap()
}

fn row(id: &str, revision: u64) -> Value {
    json!({"artifact_id":id,"type":"native_ui","session":"ops",
        "payload":{"schema":"pod_ui_v1","revision":revision,"has_command":true,
            "has_action_command":true,"spec":{"blocks":[{"body":"Status"}]}}})
}

#[test]
fn native_ui_chat_sample_never_masks_detail_at_the_same_revision() {
    let mut e = engine();
    let mut preview = row("a", 1);
    preview["preview_only"] = json!(true);
    e.open_native_canvas(&preview);
    let canvas = e.native_canvas().unwrap();
    assert!(canvas.artifact.is_none());
    let read = canvas.read.clone();
    e.panels_json(&read, json!({"artifact": row("a",1)}).as_object().unwrap());
    assert_eq!(
        e.native_canvas()
            .unwrap()
            .artifact
            .as_ref()
            .unwrap()
            .revision,
        1
    );
}

#[test]
fn native_ui_reopen_reverse_replies_and_credential_change() {
    let mut e = engine();
    e.open_native_canvas(&row("a", 1));
    let old = e.native_canvas().unwrap().read.clone();
    let types = e.native_canvas().unwrap().types.clone();
    e.close_native_canvas();
    e.open_native_canvas(&row("a", 2));
    assert!(e.panels_json(&old, json!({"artifact":row("a",9)}).as_object().unwrap()));
    e.panels_json(&types, json!({"org_connected":true}).as_object().unwrap());
    assert!(!e.native_canvas().unwrap().org_connected);
    let read = e.native_canvas().unwrap().read.clone();
    e.native_command(NativeCommand::Refresh);
    let refresh = e.native_canvas().unwrap().write.clone();
    e.panels_json(
        &refresh,
        json!({"artifact":row("a",4)}).as_object().unwrap(),
    );
    e.panels_json(&read, json!({"artifact":row("a",3)}).as_object().unwrap());
    assert_eq!(
        e.native_canvas()
            .unwrap()
            .artifact
            .as_ref()
            .unwrap()
            .revision,
        4
    );
    let mut late = row("a", 2);
    e.reconcile_native_item(&mut late);
    assert_eq!(late["revision"], 4);
    e.token = "repaired".into();
    assert!(e.native_canvas().is_none());
    e.native_command(NativeCommand::Share);
    assert!(!e.native_canvas.as_ref().unwrap().busy());
    e.set_base_url("http://127.0.0.1:2");
    assert!(e.native_canvas.is_none() && e.artifact_by_id("a").is_none());
    e.open_native_canvas(&row("a", 1));
    assert_eq!(
        e.native_canvas()
            .unwrap()
            .artifact
            .as_ref()
            .unwrap()
            .revision,
        1
    );
}

#[test]
fn native_ui_reconnect_retires_old_requests_and_a_404_removes_the_canvas() {
    let mut e = engine();
    e.open_native_canvas(&row("a", 2));
    e.native_command(NativeCommand::Refresh);
    let old = e.native_canvas().unwrap().write.clone();
    let read = e.native_canvas().unwrap().read.clone();
    e.suspend_native();
    assert!(e.native_canvas().unwrap().busy());
    assert!(e.native_session("ops").is_none());
    e.reconnect_native();
    let c = e.native_canvas().unwrap();
    assert!(c.loading() && c.read != read && !c.busy() && !c.error.is_empty());
    let tag = c.read.clone();
    e.panels_json(&old, json!({"artifact":row("a",7)}).as_object().unwrap());
    assert_eq!(
        e.native_canvas()
            .unwrap()
            .artifact
            .as_ref()
            .unwrap()
            .revision,
        2
    );
    e.panels_failure(&read, "expired", 404);
    assert!(e.native_canvas().is_some());
    e.panels_failure(&tag, "gone", 404);
    assert!(e.native_canvas().is_none());
}

#[test]
fn native_ui_only_local_matching_snapshots_can_be_shared() {
    let mut e = engine();
    let mut item = row("a", 1);
    item["payload"]["source"] = json!("org");
    item["payload"]["type_id"] = json!("board");
    item["payload"]["portable_digest"] = json!("a".repeat(64));
    let allowed = json!({"org_connected":true,"can_publish":true});
    e.open_native_canvas(&item);
    let t = e.native_canvas().unwrap().types.clone();
    e.panels_json(&t, allowed.as_object().unwrap());
    assert!(e.native_canvas().unwrap().shareable_type().is_empty());
    item["payload"]["source"] = json!("local");
    for flags in [
        json!({"org_connected":true}),
        json!({"org_connected":false,"can_publish":true}),
        json!({"org_connected":true,"can_publish":false}),
    ] {
        e.open_native_canvas(&item);
        let t = e.native_canvas().unwrap().types.clone();
        e.panels_json(&t, flags.as_object().unwrap());
        assert!(e.native_canvas().unwrap().shareable_type().is_empty());
    }
    e.open_native_canvas(&item);
    let t = e.native_canvas().unwrap().types.clone();
    e.panels_json(&t, allowed.as_object().unwrap());
    assert_eq!(e.native_canvas().unwrap().shareable_type(), "board");
    e.native_command(NativeCommand::Share);
    let share = e.native_canvas().unwrap().write.clone();
    let wrong = json!({"verified":true,"type_id":"board","portable_digest":"b".repeat(64)});
    e.panels_json(&share, wrong.as_object().unwrap());
    assert!(!e.native_canvas().unwrap().error.is_empty());
    assert!(e.native_canvas().unwrap().message.is_empty());
}

#[test]
fn native_ui_promotion_receipt_must_match_the_requested_type() {
    let mut e = engine();
    e.open_native_canvas(&row("a", 1));
    let t = e.native_canvas().unwrap().types.clone();
    e.panels_json(
        &t,
        json!({"org_connected":true,"can_publish":true})
            .as_object()
            .unwrap(),
    );
    for mismatch in [
        json!({"type_id":"other","portable_digest":"a".repeat(64)}),
        json!({"type_id":"board","portable_digest":"short"}),
        json!({"type_id":"board"}),
    ] {
        e.native_command(NativeCommand::Promote {
            type_id: "board".into(),
            name: "Board".into(),
        });
        let save = e.native_canvas().unwrap().write.clone();
        e.panels_json(&save, mismatch.as_object().unwrap());
        let c = e.native_canvas().unwrap();
        assert!(c.shareable_type().is_empty() && c.saved_type.is_empty());
        assert!(!c.error.is_empty() && c.message.is_empty());
    }
}

#[test]
fn native_ui_action_requests_one_generator_refresh_despite_pending_get() {
    let mut e = engine();
    e.open_native_canvas(&row("a", 1));
    let read = e.native_canvas().unwrap().read.clone();
    e.native_command(NativeCommand::Action {
        id: "check".into(),
        payload: json!({}),
    });
    let action = e.native_canvas().unwrap().write.clone();
    e.panels_json(
        &action,
        json!({"ok":true,"refresh":true,"message":"done"})
            .as_object()
            .unwrap(),
    );
    let refresh = e.native_canvas().unwrap().write.clone();
    assert!(refresh.starts_with("native-ui:refresh:"));
    e.panels_json(
        &refresh,
        json!({"artifact":row("a",2)}).as_object().unwrap(),
    );
    e.panels_json(&read, json!({"artifact":row("a",1)}).as_object().unwrap());
    let canvas = e.native_canvas().unwrap();
    assert!(!canvas.busy() && !canvas.loading());
    assert_eq!(canvas.artifact.as_ref().unwrap().revision, 2);
    assert_eq!(canvas.message, "done");
}

#[test]
fn native_ui_list_can_overtake_detail_without_reviving_a_closed_canvas() {
    let mut e = engine();
    e.open_native_canvas(&row("a", 1));
    let initial = e.native_canvas().unwrap().read.clone();
    e.patch_artifact("a", Some(row("a", 5)));
    e.panels_json(
        &initial,
        json!({"artifact":row("a",3)}).as_object().unwrap(),
    );
    assert_eq!(
        e.native_canvas()
            .unwrap()
            .artifact
            .as_ref()
            .unwrap()
            .revision,
        5
    );
    e.read_native();
    let next = e.native_canvas().unwrap().read.clone();
    e.patch_artifact("a", None);
    e.panels_json(&next, json!({"artifact":row("a",6)}).as_object().unwrap());
    assert!(e.native_canvas().is_none());
    assert!(e.artifact_by_id("a").is_none());
}

#[test]
fn native_ui_ignores_other_ids_and_hides_disconnected_sharing() {
    let mut e = engine();
    let mut item = row("a", 3);
    item["payload"]["type_id"] = json!("already-saved");
    e.open_native_canvas(&item);
    let c = e.native_canvas().unwrap();
    let (read, types) = (c.read.clone(), c.types.clone());
    e.panels_json(&types, json!({"org_connected":false}).as_object().unwrap());
    e.panels_json(&read, json!({"artifact":row("b",7)}).as_object().unwrap());
    let c = e.native_canvas().unwrap();
    assert_eq!(c.artifact.as_ref().unwrap().id, "a");
    assert!(!c.read_error.is_empty() && c.shareable_type().is_empty());
    e.native_command(NativeCommand::Share);
    assert!(!e.native_canvas().unwrap().busy());
}

#[test]
fn native_ui_newer_preview_triggers_full_read_instead_of_mounting_partial_content() {
    let mut e = engine();
    let first = row("a", 2);
    e.open_native_canvas(&first);
    let mut sample = row("a", 3);
    sample["payload"]["preview_only"] = json!(true);
    e.patch_artifact("a", Some(sample));
    let c = e.native_canvas().unwrap();
    assert_eq!(c.artifact.as_ref().unwrap().revision, 2);
    assert!(c.again);
    let read = c.read.clone();
    e.panels_json(&read, json!({"artifact":first}).as_object().unwrap());
    let fresh = e.native_canvas().unwrap().read.clone();
    assert_ne!(fresh, read);
    e.panels_json(&fresh, json!({"artifact":row("a",3)}).as_object().unwrap());
    assert_eq!(
        e.native_canvas()
            .unwrap()
            .artifact
            .as_ref()
            .unwrap()
            .revision,
        3
    );
}

#[test]
fn native_ui_sse_coalesces_and_only_explicit_commands_write() {
    let mut e = engine();
    e.open_native_canvas(&row("a", 1));
    let read = e.native_canvas().unwrap().read.clone();
    for kind in ["artifact_updated", "artifact-updated"] {
        e.handle_sse(SseSignal::Event(
            json!({"type":kind,"artifact_id":"a"})
                .as_object()
                .unwrap()
                .clone(),
        ));
        assert!(e.native_canvas().unwrap().again);
    }
    e.panels_json(&read, json!({"artifact":row("a",2)}).as_object().unwrap());
    let c = e.native_canvas().unwrap();
    assert!(c.loading() && c.read != read && !c.again && !c.busy());
    let trailing = c.read.clone();
    e.panels_json(
        &trailing,
        json!({"artifact":row("a",3)}).as_object().unwrap(),
    );
    assert!(!e.native_updated("another"));
    e.native_command(NativeCommand::Promote {
        type_id: "board".into(),
        name: "Board".into(),
    });
    let save = e.native_canvas().unwrap().write.clone();
    e.panels_json(
        &save,
        json!({"type_id":"board","portable_digest":"ab".repeat(32)})
            .as_object()
            .unwrap(),
    );
    e.native_command(NativeCommand::Share);
    assert!(!e.native_canvas().unwrap().busy());
    let types = e.native_canvas().unwrap().types.clone();
    e.panels_json(
        &types,
        json!({"org_connected":true,"can_publish":true})
            .as_object()
            .unwrap(),
    );
    assert_eq!(e.native_canvas().unwrap().shareable_type(), "board");
    e.native_command(NativeCommand::Share);
    assert!(e.native_canvas().unwrap().busy());
    e.close_native_canvas();
    assert!(!e.native_updated("a"));
}
