//! --check inline-photos exercises mounted image models and real fake-Host GETs.
use std::time::Duration;

use serde_json::json;
use slint::{ComponentHandle, Model};

use super::{Stage, check, control, requests, run_stages, shot};
use crate::{App, AppWindow, ArtifactBridge, MessageImage, ReportBridge};

const PEER: &str = "@fake-host-2/nova";
const COLLISION: &str = "/media/inline-collision";

fn image(app: &App, session: &str, id: &str, index: usize) -> Option<MessageImage> {
    let panes = app.pane_state.borrow();
    let pane = panes.iter().find(|p| p.session == session && p.is_shown())?;
    let row = pane.messages.iter().find(|row| row.id == id)?;
    row.blocks.iter().find(|b| b.kind == "images")?.images.row_data(index)
}

fn width(app: &App, session: &str, id: &str, index: usize) -> u32 {
    image(app, session, id, index).filter(|i| i.loaded && !i.failed).map_or(0, |i| i.image.size().width)
}

fn enlarged(window: &AppWindow) -> u32 {
    if window.get_overlay() != "image" { return 0; }
    let report = window.global::<ReportBridge>();
    report.get_image_view_images().row_data(report.get_image_view_index() as usize)
        .filter(|i| i.loaded && !i.failed).map_or(0, |i| i.image.size().width)
}

fn click(window: &AppWindow, id: &str, index: i32) {
    window.global::<ArtifactBridge>().invoke_image_clicked(crate::artifacts_view::image_key(id, 0).into(), index);
    check(window.get_overlay() == "image", "the image block opened");
}

fn publish(id: &str, text: &str) {
    let update = json!({"session":"rachel", "turns":[
        {"id":id,"role":"assistant","kind":"note","origin":"note","text":text}
    ]});
    check(control("/__control/upsert", &update).is_ok(), "published a photo revision");
}

pub(super) fn run(out: String) {
    let gallery = out.clone();
    let stages: Vec<Stage> = vec![
        ("seed photos", Box::new(|app, _, _| {
            if app.active_session() != "rachel" || app.engine.borrow().connection_state() != "live" { return false; }
            publish("photos", "![One](/media/reader.png)\n![Two](clarp-media://asset/screenshot-inline)");
            publish("early", "![Slow](/media/inline-early)");
            true
        })),
        ("open before delivery", Box::new(|app, window, _| {
            let Some(i) = image(app, "rachel", "early", 0) else { return false };
            check(!i.loaded && !i.failed, "opened a pending inline thumbnail");
            click(window, "early", 0);
            true
        })),
        ("early tap reaches full resolution", Box::new(|app, window, _| {
            if enlarged(window) != 2048 || width(app, "rachel", "photos", 1) != 400
                || width(app, "rachel", "photos", 0) != 400 { return false; }
            check(width(app, "rachel", "early", 0) == 960, "the inline image stays at 960 px");
            check(requests("GET", "/media/inline-early").len() == 1, "one early GET");
            crate::commands::close_overlay(app, window);
            click(window, "photos", 0);
            true
        })),
        ("warm first tile", Box::new(|_, window, _| {
            if enlarged(window) != 1440 { return false; }
            window.global::<ReportBridge>().invoke_image_view_moved(1);
            true
        })),
        ("warm second tile", Box::new(move |app, window, _| {
            if enlarged(window) != 2048 { return false; }
            check(width(app, "rachel", "photos", 0) == 400 && width(app, "rachel", "photos", 1) == 400,
                "gallery cells hold only thumbnails");
            shot(&gallery, "inline-warm");
            window.global::<ReportBridge>().invoke_image_view_moved(-1);
            check(enlarged(window) == 1440, "the cached first tile reopens immediately");
            for path in ["/media/reader.png", "/media/screenshot-inline"] {
                check(requests("GET", path).len() == 1, &format!("one GET across the upgrade and revisit for {path}"));
            }
            publish("photos", "![One](/media/img-a?version=2)\n![Two](clarp-media://asset/screenshot-inline)");
            true
        })),
        ("edited viewer closes", Box::new(|app, window, _| {
            if !image(app, "rachel", "photos", 0).is_some_and(|i| i.url == "/media/img-a?version=2" && i.loaded) {
                return false;
            }
            check(window.get_overlay() != "image" && window.global::<ReportBridge>().get_image_view_images().row_count() == 0,
                "editing the same block ID retires its lightbox");
            let peer = std::env::var("CLARP_TEST_PEER_URL").unwrap();
            let mut engine = app.engine.borrow_mut();
            let base = engine.base_url().to_owned();
            engine.settings_mut().set(clarp_core::hosts::KEY,
                json!([{"url":base,"name":"Fake Host"},{"url":peer,"name":"Peer Host"}]));
            engine.set_all_hosts(true);
            drop(engine);
            crate::pump();
            true
        })),
        ("split peer", Box::new(|app, _, _| {
            if app.engine.borrow().roster().find(PEER).is_none() { return false; }
            app.engine.borrow_mut().with_panes(|p| p.split_active("vertical", PEER));
            crate::pump();
            true
        })),
        ("peer lightbox", Box::new(|app, window, _| {
            if app.active_session() != PEER || width(app, PEER, "n2", 0) != 330 { return false; }
            click(window, "n2", 0);
            publish("collision", "![Primary](/media/inline-collision)");
            true
        })),
        ("other pane delivers the same path", Box::new(move |app, window, _| {
            if width(app, "rachel", "collision", 0) != 280 { return false; }
            check(enlarged(window) == 330 && width(app, PEER, "n2", 0) == 330,
                "the primary delivery cannot patch the peer viewer or row");
            shot(&out, "inline-peer");
            let id = app.pane_state.borrow().iter().find(|p| p.session == "rachel").unwrap().id.clone();
            app.engine.borrow_mut().with_panes(|p| p.focus_pane(&id));
            crate::pump();
            check(window.get_overlay() != "image", "switching the display pane dismisses the old viewer");
            click(window, "collision", 0);
            let base = app.engine.borrow().base_url().to_owned();
            app.engine.borrow_mut().connect_to_server(&base, "cld_probe_paired_device");
            crate::pump();
            check(window.get_overlay() != "image" && width(app, "rachel", "collision", 0) != 280,
                "neither model carries old pixels across a same-URL credential change");
            true
        })),
        ("replacement credentials", Box::new(|app, window, _| {
            if width(app, "rachel", "collision", 0) != 710 { return false; }
            let reads = requests("GET", COLLISION);
            check(reads.len() == 2 && reads[0]["authorization"] == "Bearer probe-token"
                && reads[1]["authorization"] == "Bearer cld_probe_paired_device",
                "one read per primary credential under the same URL");
            click(window, "collision", 0);
            check(enlarged(window) == 710, "only replacement pixels can be enlarged");
            publish("revoke", "![Revoked](/media/inline-early?revision=retired)");
            true
        })),
        ("revoke a pending read", Box::new(|app, window, _| {
            if !requests("GET", "/media/inline-early").iter().any(|r| r["query"]["revision"] == "retired") {
                return false;
            }
            check(enlarged(window) == 710 && width(app, "rachel", "revoke", 0) == 0,
                "the replacement viewer is active when the delayed read starts");
            app.engine.borrow_mut().forget_credential();
            crate::pump();
            check(window.get_overlay() != "image" && width(app, "rachel", "collision", 0) == 0,
                "forgetting the credential retires row and viewer");
            true
        })),
        ("no late resurrection", Box::new(|app, window, elapsed| {
            if elapsed < Duration::from_secs(2) { return false; }
            check(enlarged(window) == 0 && width(app, "rachel", "collision", 0) == 0
                && width(app, "rachel", "revoke", 0) == 0
                && requests("GET", COLLISION).len() == 2, "no revived image or anonymous fetch");
            true
        })),
    ];
    run_stages(stages);
}
