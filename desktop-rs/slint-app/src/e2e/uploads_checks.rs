use super::{Stage, check, media_capture, requests, run_stages};
use crate::{
    UploadsBridge,
    control::registry::{DesktopCommand::*, DesktopCommandRegistry},
};
use serde_json::json;
use slint::{ComponentHandle, Model};

fn capture(out: &str, name: &'static str) -> Stage {
    media_capture(
        out,
        "uploads",
        name,
        |w, elapsed| !w.global::<UploadsBridge>().get_busy() && elapsed >= std::time::Duration::from_millis(250),
        move |w| {
            let bridge = w.global::<UploadsBridge>();
            if name == "uploads" {
                for file in bridge.get_files().iter() {
                    println!("uploads owner {} {:?}", file.key, file.detail.as_str());
                    println!("uploads badge {} {:?}", file.key, file.badge.as_str());
                }
                for (index, label) in bridge.get_agents().iter().enumerate() {
                    println!("uploads filter {index} {:?}", label.as_str());
                }
            }
            if name == "uploads-empty" {
                check(
                    bridge.get_agent() == 2 && bridge.get_kind() == 1
                        && bridge.get_files().row_count() == 0 && !bridge.get_status().is_empty(),
                    "audio and the second agent have no matching files",
                );
            }
        },
    )
}

pub(super) fn run(out: String) {
    run_stages(vec![
        (
            "open uploads",
            Box::new(|app, w, _| {
                if app.active_session() != "rachel" || !app.engine.borrow().uploads_supported("") {
                    return false;
                }
                app.set_draft_at(&app.active_id(), "Listen", 6);
                DesktopCommandRegistry::tray(UploadsOpen, json!({})).unwrap();
                check(w.get_surface() == "uploads", "uploads surface");
                true
            }),
        ),
        (
            "uploads loaded",
            Box::new(|_, w, _| {
                let b = w.global::<UploadsBridge>();
                if b.get_files().row_count() != 2 {
                    return false;
                }
                // i18n: Uploads, total number of files before filtering
                let files = clarp_core::tr!("{n} file" | "{n} files" % 2);
                check(b.get_totals().as_str() == format!("{files} · 8 B"), "file count and bytes");
                println!("uploads totals {:?}", b.get_totals().as_str());
                true
            }),
        ),
        capture(&out, "uploads"),
        (
            "search by filename",
            Box::new(|_, w, _| {
                let b = w.global::<UploadsBridge>();
                let filter = || b.invoke_upload_action("filter".into(), "".into());
                for query in ["FIELD TEAM", "rachel"] {
                    b.set_query(query.into());
                    filter();
                    check(
                        b.get_files().row_count() == 1
                            && b.get_files().row_data(0).is_some_and(|row| row.key == "b"),
                        &format!("search finds the document by {query}"),
                    );
                }
                b.set_query("REPORT".into());
                filter();
                check(
                    b.get_files().row_count() == 1 && b.get_files().row_data(0).unwrap().key == "b",
                    "live search",
                );
                true
            }),
        ),
        capture(&out, "uploads-search"),
        (
            "filter by type",
            Box::new(|_, w, _| {
                let b = w.global::<UploadsBridge>();
                let filter = || b.invoke_upload_action("filter".into(), "".into());
                b.set_query("".into());
                b.set_kind(1);
                filter();
                check(
                    b.get_files().row_count() == 1 && b.get_files().row_data(0).unwrap().key == "a",
                    "audio filter",
                );
                true
            }),
        ),
        capture(&out, "uploads-audio"),
        (
            "filter by contact",
            Box::new(|_, w, _| {
                let b = w.global::<UploadsBridge>();
                let filter = || b.invoke_upload_action("filter".into(), "".into());
                b.set_agent(2);
                filter();
                check(b.get_files().row_count() == 0, "agent intersection");
                true
            }),
        ),
        capture(&out, "uploads-empty"),
        (
            "open audio",
            Box::new(|_, w, _| {
                let b = w.global::<UploadsBridge>();
                let filter = || b.invoke_upload_action("filter".into(), "".into());
                b.set_agent(0);
                b.set_kind(0);
                filter();
                b.invoke_upload_action("open".into(), "a".into());
                true
            }),
        ),
        (
            "attach existing upload",
            Box::new(|app, w, _| {
                if !std::fs::read_to_string(std::env::var("CLARP_TEST_OPEN_URL").unwrap())
                    .unwrap_or_default()
                    .contains("Interview.m4a")
                {
                    return false;
                }
                w.global::<UploadsBridge>()
                    .invoke_upload_action("send".into(), "a".into());
                let attachments = app.engine.borrow().attachments("rachel");
                check(
                    w.get_surface() == "chats"
                        && app.active_draft() == "Listen"
                        && attachments.len() == 1
                        && attachments[0]["path"]
                            == "/srv/data/uploads/anna/u-0123456789abcdef01234567-Interview.m4a"
                        && requests("POST", "/upload").is_empty(),
                    "forward without uploading or sending",
                );
                DesktopCommandRegistry::tray(OpenUploads, json!({})).unwrap();
                true
            }),
        ),
        (
            "confirm deletion",
            Box::new(|_, w, _| {
                let b = w.global::<UploadsBridge>();
                if b.get_busy() {
                    return false;
                }
                DesktopCommandRegistry::tray(UploadsDelete, json!({"id":"a"})).unwrap();
                check(
                    b.get_confirming() == "a" && requests("DELETE", "/uploads/a").is_empty(),
                    "confirmation required",
                );
                true
            }),
        ),
        capture(&out, "uploads-confirm"),
        (
            "cancel removal",
            Box::new(|_, w, _| {
                let b = w.global::<UploadsBridge>();
                b.invoke_upload_action("cancel".into(), "".into());
                check(
                    b.get_confirming().is_empty() && !b.get_busy()
                        && b.get_files().row_count() == 2
                        && requests("DELETE", "/uploads/a").is_empty(),
                    "cancel keeps both uploads without a delete request",
                );
                true
            }),
        ),
        (
            "reopen removal",
            Box::new(|_, w, _| {
                let b = w.global::<UploadsBridge>();
                if !b.get_confirming().is_empty() || b.get_busy() {
                    return false;
                }
                b.invoke_upload_action("delete".into(), "a".into());
                true
            }),
        ),
        (
            "submit the confirmed deletion",
            Box::new(|_, w, _| {
                let b = w.global::<UploadsBridge>();
                check(b.get_confirming() == "a" && requests("DELETE", "/uploads/a").is_empty(),
                    "the library waits for an explicit confirmation");
                b.invoke_upload_action("confirm".into(), "a".into());
                true
            }),
        ),
        (
            "updated totals",
            Box::new(|_, w, _| {
                let b = w.global::<UploadsBridge>();
                if b.get_busy() {
                    return false;
                }
                // i18n: Uploads, remaining file after removing the first one
                let files = clarp_core::tr!("{n} file" | "{n} files" % 1);
                println!("uploads totals {:?}", b.get_totals().as_str());
                check(
                    b.get_totals().as_str() == format!("{files} · 4 B")
                        && b.get_files().row_count() == 1
                        && b.get_files().row_data(0).is_some_and(|row| row.key == "b")
                        && b.get_agents().row_count() == 2
                        && b.get_agents().row_data(1).is_some_and(|label| label.contains("rachel"))
                        && b.get_confirming().is_empty()
                        && requests("DELETE", "/uploads/a").len() == 1,
                    "delete once and refresh",
                );
                true
            }),
        ),
        capture(&out, "uploads-deleted"),
    ]);
}
