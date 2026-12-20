use super::{check, requests, run_stages, shot};
use crate::{
    UploadsBridge,
    control::registry::{DesktopCommand::*, DesktopCommandRegistry},
};
use serde_json::json;
use slint::{ComponentHandle, Model};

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
            "filter uploads",
            Box::new(move |_, w, _| {
                let b = w.global::<UploadsBridge>();
                if b.get_files().row_count() != 2 {
                    return false;
                }
                check(b.get_totals() == "2 files · 8 B", "file count and bytes");
                shot(&out, "uploads");
                let filter = || b.invoke_upload_action("filter".into(), "".into());
                b.set_query("REPORT".into());
                filter();
                check(
                    b.get_files().row_count() == 1 && b.get_files().row_data(0).unwrap().key == "b",
                    "live search",
                );
                b.set_query("".into());
                b.set_kind(1);
                filter();
                check(
                    b.get_files().row_count() == 1 && b.get_files().row_data(0).unwrap().key == "a",
                    "audio filter",
                );
                b.set_agent(2);
                filter();
                check(b.get_files().row_count() == 0, "agent intersection");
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
                check(
                    b.get_totals() == "1 file · 4 B"
                        && b.get_files().row_count() == 1
                        && requests("DELETE", "/uploads/a").len() == 1,
                    "delete once and refresh",
                );
                true
            }),
        ),
    ]);
}
