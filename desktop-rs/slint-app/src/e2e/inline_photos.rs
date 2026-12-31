//! --check inline-photos exercises mounted image models and real fake-Host GETs.
pub(super) mod handshake;

use clarp_core::chat_key::Session;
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
    let app = crate::app().unwrap();
    click_in(window, &app.active_session(), id, index);
}

fn click_in(window: &AppWindow, session: &str, id: &str, index: i32) {
    let app = crate::app().unwrap();
    let pane = app.pane_state.borrow().iter()
        .find(|p| p.session == session && p.is_shown()).unwrap().id.clone();
    let block = app.picture_row(&pane, id).unwrap().blocks.row_data(0).unwrap();
    let before = app.active_session();
    window.global::<ArtifactBridge>().invoke_image_clicked(pane.into(), block.key, block.image_ticket, index);
    println!("inline-photo {id} owner={session} previous={before} active={} viewer={} mounted={}",
        app.active_session(), enlarged(window), width(&app, session, id, index as usize));
    check(app.active_session() == session, "the viewer follows the tapped pane");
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
    let title = "Annual landscape survey and field notes ".repeat(10);
    let first_caption = format!("{title}, 1 / 2");
    let old_ticket = std::rc::Rc::new(std::cell::Cell::new(0));
    let saved_ticket = old_ticket.clone();
    let stages: Vec<Stage> = vec![
        ("seed photos", Box::new(move |app, _, _| {
            if app.active_session() != "rachel" || app.engine.borrow().connection_state() != "live" { return false; }
            publish("photos", &format!("![{title}](/media/reader.png)\n![Two](clarp-media://asset/screenshot-inline)"));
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
        handshake::gallery_controls(out.clone(), first_caption),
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
            crate::artifacts_view::evict_reusable_pictures();
            app.refresh(&[clarp_engine::Change::Updates]);
            check(enlarged(window) == 1440, "eviction and a full refresh keep the completed viewer frame");
            true
        })),
        ("evicted viewer stays complete", Box::new(|app, window, _| {
            app.refresh(&[clarp_engine::Change::Updates]);
            check(enlarged(window) == 1440 && requests("GET", "/media/reader.png").len() == 1,
                "the selected viewer did not issue a replacement GET");
            publish("photos", "![One](/media/img-a?version=2)\n![Two](clarp-media://asset/screenshot-inline)");
            true
        })),
        ("edited viewer closes", Box::new(move |app, window, _| {
            if !image(app, "rachel", "photos", 0).is_some_and(|i| i.url == "/media/img-a?version=2" && i.loaded) {
                return false;
            }
            check(window.get_overlay() != "image" && window.global::<ReportBridge>().get_image_view_images().row_count() == 0,
                "editing the same block ID retires its lightbox");
            saved_ticket.set(app.picture_row(&app.active_id(), "photos").unwrap().blocks.row_data(0).unwrap().image_ticket);
            click(window, "photos", 0);
            check(enlarged(window) == 400, "the replacement tile is already native size");
            check(control("/__control/agent", &json!({"session":"rachel","set":{"agent_id":"photo-owner-2"}})).is_ok(),
                "replace the agent behind the same session");
            true
        })),
        ("roster replacement", Box::new(move |app, window, _| {
            if app.engine.borrow().transcript_image_agent("rachel") != "photo-owner-2" { return false; }
            check(window.get_overlay() != "image", "same slug, new owner dismissed the old viewer");
            if width(app, "rachel", "photos", 0) != 400 { return false; }
            window.global::<ArtifactBridge>().invoke_image_clicked(
                app.active_id(), "img:photos:0".into(), old_ticket.get(), 0);
            check(window.get_overlay() != "image", "a stale click cannot open the new owner's identical block");
            let reads = requests("GET", "/media/img-a");
            check(reads.iter().filter(|r| r["query"]["version"] == "2").count() == 2,
                "a mutable URL was read again for the new agent");
            let missing: String = (0..65).map(|i| format!("![Missing {i}](/media/gone?photo={i})\n")).collect();
            publish("missing", &missing);
            true
        })),
        ("65 failed photos settle", Box::new(|app, window, _| {
            if !(0..65).all(|i| image(app, "rachel", "missing", i).is_some_and(|item| item.failed && !item.loaded)) {
                return false;
            }
            for _ in 0..3 {
                app.refresh(&[clarp_engine::Change::Updates]);
            }
            click(window, "missing", 0);
            check(window.global::<ReportBridge>().get_image_view_images().row_data(0).is_some_and(|i| i.failed),
                "the viewer observes the same refusal");
            crate::commands::close_overlay(app, window);
            true
        })),
        ("no retry storm", Box::new(|_, _, _| {
            let reads = requests("GET", "/media/gone");
            let photos: Vec<_> = reads.iter().filter_map(|r| r["query"]["photo"].as_str()).collect();
            check(photos.len() == 65 && photos.iter().collect::<std::collections::HashSet<_>>().len() == 65,
                "65 missing URLs made exactly 65 reads across unrelated updates");
            publish("missing", "Missing photos removed.");
            let rows: Vec<_> = (0..24).map(|n| json!({
                "id":format!("viewport-{n}"), "role":"assistant", "kind":"note", "origin":"note",
                "text":format!("![Viewport {n}](/media/img-b?viewport={n})")
            })).collect();
            check(control("/__control/upsert", &json!({"session":"rachel", "turns":rows})).is_ok(),
                "published a long photo history");
            true
        })),
        ("only nearby rows hold pixels", Box::new(|app, _, _| {
            if width(app, "rachel", "viewport-23", 0) != 400 || !app.active_report().reading_the_end() { return false; }
            check(width(app, "rachel", "viewport-0", 0) == 0, "distant first row has released its pixels");
            let at = app.active_messages().unwrap().iter().position(|row| row.id == "viewport-0").unwrap();
            app.scroll_to_row(at);
            true
        })),
        ("scroll reverses demand", Box::new(|app, _, _| {
            if width(app, "rachel", "viewport-0", 0) != 400 || width(app, "rachel", "viewport-23", 0) != 0 {
                return false;
            }
            app.to_latest();
            true
        })),
        ("hide and release photos", Box::new(|app, window, _| {
            if !app.active_report().reading_the_end() || width(app, "rachel", "viewport-23", 0) != 400 { return false; }
            crate::platform::desktop::set_shown(window, false);
            crate::artifacts_view::trim_caches();
            check(width(app, "rachel", "viewport-23", 0) == 0, "hidden window releases the visible thumbnail");
            true
        })),
        ("show without a transcript update", Box::new(|_, window, _| {
            crate::platform::desktop::set_shown(window, true);
            true
        })),
        ("tail restored", Box::new(|app, _, _| {
            if !app.active_report().reading_the_end() || width(app, "rachel", "viewport-23", 0) != 400 { return false; }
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
            app.engine.borrow_mut().with_panes(|p| p.split_active("vertical", &clarp_core::chat_key::Session::new(PEER)));
            crate::pump();
            true
        })),
        ("peer lightbox", Box::new(|app, window, _| {
            if app.active_session() != PEER || width(app, PEER, "n2", 0) != 330 { return false; }
            click(window, "n2", 0);
            publish("n2", "![Primary](/media/inline-collision)");
            true
        })),
        ("other pane delivers the same path", Box::new(move |app, window, _| {
            if width(app, "rachel", "n2", 0) != 280 { return false; }
            check(enlarged(window) == 330 && width(app, PEER, "n2", 0) == 330,
                "the primary delivery cannot patch the peer viewer or row");
            shot(&out, "inline-peer");
            crate::commands::close_overlay(app, window);
            true
        })),
        ("pointer in inactive split", Box::new(|app, window, _| {
            use i_slint_backend_testing::ElementQuery;
            let pane = app.pane_state.borrow().iter().find(|p| p.session == "rachel").unwrap().id.clone();
            let id = format!("photo:{pane}:img:n2:0:0");
            let Some(tile) = ElementQuery::from_root(window)
                .match_predicate(move |e| e.accessible_id().is_some_and(|v| v == id.as_str()))
                .find_first() else { return false };
            let (x, y, w, h) = super::rect(&tile);
            if w <= 0.0 || h <= 0.0 { return false; }
            check(app.active_session() == PEER, "the other pane still has focus");
            super::click_at(window, x + w / 2.0, y + h / 2.0);
            check(app.active_session() == "rachel" && enlarged(window) == 280,
                "a real click on the inactive pane opens its own n2 despite the key collision");
            let peer = app.pane_state.borrow().iter().find(|p| p.session == PEER).unwrap().id.clone();
            app.engine.borrow_mut().with_panes(|p| p.focus_pane(&peer));
            crate::pump();
            check(window.get_overlay() != "image", "switching the display pane dismisses the old viewer");
            app.engine.borrow_mut().with_panes(|p| p.focus_pane(&pane));
            crate::pump();
            click(window, "n2", 0);
            let old_images = app.picture_row(&pane, "n2").unwrap().blocks.row_data(0).unwrap().images;
            let base = app.engine.borrow().base_url().to_owned();
            app.engine.borrow_mut().connect_to_server(&base, "cld_probe_paired_device");
            crate::pump();
            check(window.get_overlay() != "image" && width(app, "rachel", "n2", 0) != 280,
                "neither model carries old pixels across a same-URL credential change");
            check(old_images.row_data(0).is_none_or(|item| !item.loaded && item.image.size().width == 0),
                "a retained row has released the retired pairing's image");
            true
        })),
        ("replacement credentials", Box::new(|app, window, _| {
            if width(app, "rachel", "n2", 0) != 710 { return false; }
            let reads = requests("GET", COLLISION);
            check(reads.len() == 2 && reads[0]["authorization"] == "Bearer probe-token"
                && reads[1]["authorization"] == "Bearer cld_probe_paired_device",
                "one read per primary credential under the same URL");
            // The reconnect can restore a split whose other pane also has
            // an n2. Send this row's own pane, exactly as its button does.
            click_in(window, "rachel", "n2", 0);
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
            println!("inline-photo revoked: active={} overlay={} viewer={} row={}",
                app.active_session(), window.get_overlay(), enlarged(window), width(app, "rachel", "n2", 0));
            check(window.get_overlay() != "image" && width(app, "rachel", "n2", 0) == 0,
                "forgetting the credential retires row and viewer");
            true
        })),
        ("no late resurrection", Box::new(|app, window, elapsed| {
            if elapsed < Duration::from_secs(2) { return false; }
            check(enlarged(window) == 0 && width(app, "rachel", "n2", 0) == 0
                && width(app, "rachel", "revoke", 0) == 0
                && requests("GET", COLLISION).len() == 2, "no revived image or anonymous fetch");
            true
        })),
    ];
    run_stages(stages);
}

/// Round trip a real PNG through the composer and authenticated fake Host.
pub(super) fn upload_image(out: String) {
    use i_slint_backend_testing::ElementQuery;
    const CAPTION: &str = "Could you review this layout?";
    let mut stages: Vec<Stage> = vec![
        ("upload PNG", Box::new(|app, _, _| {
            if app.active_session() != "rachel" || app.engine.borrow().connection_state() != "live" { return false; }
            let mut engine = app.engine.borrow_mut();
            engine.set_shared_filesystem(false);
            engine.attach_file(&Session::new("rachel"), std::path::Path::new("../docs/readme-media/desktop.png"));
            true
        })),
        ("send caption", Box::new(|app, _, _| {
            let mut engine = app.engine.borrow_mut();
            if engine.uploading() || engine.attachments(&Session::new("rachel")).is_empty() { return false; }
            engine.send_composer(&Session::new("rachel"), CAPTION, false)
        })),
    ];
    let unavailable = matches!(
        std::env::var("CLARP_TEST_UPLOAD_IMAGE").as_deref(),
        Ok("legacy" | "unadvertised")
    );
    for theme in ["obsidian-frost-dark", "lemon-pop"] {
        let out = out.clone();
        stages.push(("apply theme", Box::new(move |app, _, _| {
            app.engine.borrow_mut().set_reading_theme(theme);
            crate::pump();
            app.to_latest();
            true
        })));
        if unavailable {
            stages.push(("compact upload without preview support", Box::new(move |app, _, elapsed| {
                if elapsed < Duration::from_millis(1400) { return false; }
                let Some(send) = requests("POST", "/send").pop() else { return false };
                let body = &send["body"];
                let id = format!("u-{}", body["client_msg_id"].as_str().unwrap());
                let wire = body["text"].as_str().unwrap();
                let suffix = wire.strip_prefix(&format!("{CAPTION} /srv/data/uploads/rachel/")).unwrap();
                let rows = &app.pane_state.borrow();
                let Some(pane) = rows.iter().find(|p| p.is_shown() && p.session == "rachel") else { return false };
                let Some(row) = pane.messages.iter().find(|r| r.id == id) else { return false };
                let Some(ui) = super::native_ui_checks::element(&format!("row:{id}")) else { return false };
                if row.pending { return false; }
                shot(&out, theme);
                let (x, y, w, height) = super::rect(&ui);
                let label = super::native_ui_checks::element("upload-name:desktop.png");
                check(label.is_some_and(|e| {
                    let (left, top, width, h) = super::rect(&e);
                    e.accessible_label().is_some_and(|l| l == "desktop.png")
                        && width >= 56. && h >= 10. && left >= x && top >= y
                        && left + width <= x + w + 1. && top + h <= y + height + 1.
                }), "the compact filename is drawn within the outgoing row");
                super::gallery::verify_theme("uploaded image", theme);
                check(suffix.starts_with("u-") && suffix.ends_with("-desktop.png")
                    && requests("GET", &format!("/upload-image/rachel/{suffix}")).is_empty(),
                    "outbound path preserved without requesting unadvertised preview");
                check(row.blocks.row_count() == 2
                    && row.blocks.row_data(0).is_some_and(|b| b.text == CAPTION)
                    && row.blocks.row_data(1).is_some_and(|b| b.kind == "attachment" && b.text == "desktop.png"
                        && b.key.is_empty() && b.images.row_count() == 0 && b.image_paths.row_count() == 0),
                    "only the caption and a non-interactive file name are shown");
                check(height > 0. && height < 120., &format!("compact attachment row height {height}"));
                true
            })));
            continue;
        }
        stages.push(("visible outgoing thumbnail", Box::new(move |app, window, elapsed| {
            if elapsed < Duration::from_millis(1200) { return false; }
            let Some(send) = requests("POST", "/send").pop() else { return false };
            let body = &send["body"];
            let id = format!("u-{}", body["client_msg_id"].as_str().unwrap());
            let pane = app.active_id();
            let Some(row) = app.picture_row(&pane, &id) else { return false };
            if row.pending || width(app, "rachel", &id, 0) != 960 { return false; }
            let Some(photo) = row.blocks.row_data(1) else { return false };
            let target = format!("photo:{pane}:{}:0", photo.key);
            let Some(tile) = ElementQuery::from_root(window)
                .match_predicate(move |e| e.accessible_id().is_some_and(|v| v == target.as_str()))
                .find_first() else { return false };
            let (x, y, w, h) = super::rect(&tile);
            if w <= 0.0 || h <= 0.0 { return false; }
            super::gallery::verify_theme("uploaded image", theme);
            check(row.author == "user" && row.blocks.row_count() == 2 && row.blocks.row_data(0).unwrap().text == CAPTION
                && row.blocks.iter().all(|b| !b.text.contains("/data/uploads/")), "only the caption and thumbnail are visible");
            let path = photo.image_paths.row_data(0).unwrap();
            let suffix = path.strip_prefix("/upload-image/rachel/").unwrap();
            check(body["text"] == format!("{CAPTION} /srv/data/uploads/rachel/{suffix}")
                && !requests("GET", path.as_str()).is_empty(), "wire path preserved and uploaded PNG fetched");
            shot(&out, theme);
            if theme == "lemon-pop" {
                super::click_at(window, x + w / 2.0, y + h / 2.0);
            }
            true
        })));
    }
    if unavailable {
        if std::env::var("CLARP_TEST_UPLOAD_IMAGE").as_deref() == Ok("legacy") {
            change_upload_support(&mut stages);
        }
        return run_stages(stages);
    }
    stages.push(("original image", Box::new(|_, window, _| {
        if enlarged(window) != 1360 { return false; }
        check(true, "click opens the original 1360 px PNG");
        true
    })));
    run_stages(stages);
}

// A cached caption must gain its thumbnail after the same Host upgrades,
// and drop it again if the next handshake omits the feature.
fn change_upload_support(stages: &mut Vec<Stage>) {
    let old_requests = std::rc::Rc::new(std::cell::Cell::new((0, 0)));
    for supported in [true, false] {
        let counts = old_requests.clone();
        stages.push(("change preview offer", Box::new(move |app, _, _| {
            check(control("/__control/upload-preview", &json!({"on":supported})).is_ok(),
                  "change the fake Host's preview feature");
            if supported {
                app.engine.borrow_mut().reconnect();
            } else {
                check(control("/__control/chat-read-feature", &json!({"enabled":false,"hold":true})).is_ok(),
                    "hold the renewed server-info response");
                check(control("/__control/event", &json!({"type":"server-version", "version":"9.9.10"})).is_ok(),
                    "renegotiate the downgraded Host on the existing event stream");
            }
            true
        })));
        let mut clicked = false;
        let mut probe = None;
        let mut settled = None;
        stages.push(("reproject existing upload", Box::new(move |app, window, elapsed| {
            // A pending handshake also suppresses previews. Wait for this
            // specific response and its repaint before testing a downgrade.
            if !supported {
                let Some(generation) = probe else {
                    let engine = app.engine.borrow();
                    probe = engine.notification_check("rachel", engine.server_id());
                    if probe.is_some() {
                        check(control("/__control/chat-read-feature", &json!({"enabled":false})).is_ok(),
                            "release the same Host's renewed server-info response");
                    }
                    return false;
                };
                if !app.engine.borrow().notification_check_finished("rachel", generation) {
                    return false;
                }
                let frame = crate::headless::frames_drawn();
                if *settled.get_or_insert(frame) == frame { return false; }
            }
            if elapsed < Duration::from_millis(1000)
                || app.engine.borrow().connection_state() != "live"
                || app.engine.borrow().upload_image_supported("rachel") != supported
            {
                return false;
            }
            let Some(send) = requests("POST", "/send").pop() else { return false; };
            let body = &send["body"];
            let id = format!("u-{}", body["client_msg_id"].as_str().unwrap());
            let file = body["text"].as_str().unwrap().rsplit('/').next().unwrap();
            let fetches = requests("GET", &format!("/upload-image/rachel/{file}")).len();
            let handshakes = requests("GET", "/server-info").len();
            if supported {
                if width(app, "rachel", &id, 0) != 960 { return false; }
                if !clicked {
                    let pane = app.active_id();
                    let Some(row) = app.picture_row(&pane, &id) else { return false; };
                    let Some(block) = row.blocks.row_data(1) else { return false; };
                    clicked = super::native_ui_checks::click(&format!("photo:{pane}:{}:0", block.key));
                    return false;
                }
                if enlarged(window) != 1360 { return false; }
                check(fetches == 1, "the upgraded Host supplies the thumbnail and viewer with one GET");
                counts.set((handshakes, fetches));
            } else {
                let (previous, allowed) = counts.get();
                if handshakes <= previous || super::native_ui_checks::element("upload-name:desktop.png").is_none() {
                    return false;
                }
                check(fetches == allowed && image(app, "rachel", &id, 0).is_none()
                    && window.get_overlay() != "image" && window.global::<ReportBridge>().get_image_view_images().row_count() == 0,
                    "downgrading retires the viewer and restores the filename without another GET");
            }
            check(requests("POST", "/send").len() == 1, "no message was resent");
            true
        })));
    }
}
