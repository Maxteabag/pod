//! A short Start form can fit a folder row or the workspace field but not
//! both. Use the real folder requests, hit targets, clips and Start payload.
mod ordering;

use super::*;
use crate::AppWindow;
use chrome_layout_checks::{ancestors, descendant};
use i_slint_core::{
    item_tree::ItemRc,
    items::{Clip, ComplexText, Flickable, SimpleText, TextCursorAffinity, TextInput},
    window::WindowInner,
};
use native_ui_checks::{click, element};
use row_overlap_checks::rect as bounds;
use slint::platform::Key;

const FAVORITES: [&str; 5] = [
    "/work/engineering/shared/desktop/release-testing/parallel-checkouts/customer-experience-desktop-east",
    "/work/engineering/shared/desktop/release-testing/parallel-checkouts/customer-experience-desktop-west",
    "/work/reports",
    "/work/east/client",
    "/work/west/client",
];

fn target(w: &AppWindow, id: &str) -> Option<(ItemRc, Rect)> {
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let item = descendant(&root, id)?;
    let clip = ancestors(item.clone()).find(|a| a.downcast::<Flickable>().is_some())?;
    Some((item, bounds(&clip)))
}

fn choose(id: &'static str) -> Stage {
    let mut moved = None;
    let mut pressed = None;
    (
        "scroll to a folder and choose it",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            if let Some((x, y)) = pressed {
                scrollbar_checks::pointer("release", x, y);
                return true;
            }
            let Some((item, clip)) = target(w, id) else {
                return false;
            };
            let button = bounds(&item);
            if moved.is_some_and(|when| t - when < Duration::from_millis(400)) {
                return false;
            }
            if !within(&button, &clip) {
                let center = clip.1 + clip.3 / 2.;
                headless::wheel(
                    clip.0 + clip.2 / 2.,
                    center,
                    center - button.1 - button.3 / 2.,
                );
                moved = Some(t);
                return false;
            }
            check(
                item.is_visible(),
                &format!("visible choice {id} {button:?} in {clip:?}"),
            );
            let (x, y) = (button.0 + button.2 / 2., button.1 + button.3 / 2.);
            crate::platform::desktop::pane_press(slint::LogicalPosition::new(x, y), true);
            scrollbar_checks::pointer("press", x, y);
            // Reproject while the pointer is down. The next tick must
            // release the same painted button, with its original path.
            launch_view::refresh(&app_now(), w, &[clarp_engine::Change::Launch]);
            pressed = Some((x, y));
            false
        }),
    )
}

fn chosen(out: &str, shot_name: &'static str, path: String) -> Stage {
    let out = out.to_owned();
    (
        shot_name,
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(500) {
                return false;
            }
            let start = w.global::<StartAgent>();
            let Some((node, clip)) = target(w, "start-workspace") else {
                return false;
            };
            let place = bounds(&node);
            let field = node.downcast::<TextInput>().expect("workspace input");
            let input = field.as_pin_ref();
            check(
                start.get_workspace() == path.as_str() && input.text() == path.as_str(),
                &format!("the workspace holds {path}"),
            );
            check(
                node.is_visible() && within(&place, &clip),
                &format!("the chosen workspace {place:?} fits in {clip:?}"),
            );
            check(
                input.has_focus() && input.selection_anchor_and_cursor().1 == path.len(),
                "the workspace owns the caret at the end of the path",
            );
            check(
                start.get_can_start() && posts("/agents").is_empty(),
                "the choice did not submit the form",
            );
            shot(&out, shot_name);
            true
        }),
    )
}

// A correct byte offset does not imply visible ink. Check the first or last
// word against both the field's own text clip and the scrolling form.
fn edge(out: &str, label: &'static str, next: Option<Key>) -> Stage {
    let out = out.to_owned();
    (
        label,
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            let Some((node, form)) = target(w, "start-workspace") else {
                return false;
            };
            let clip = ancestors(node.clone())
                .find(|n| n.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()))
                .expect("workspace clip");
            let viewport = bounds(&clip);
            let field = node.downcast::<TextInput>().expect("workspace input");
            let input = field.as_pin_ref();
            let path = FAVORITES[1];
            let end = label != "Home";
            let (lo, hi, at) = if end {
                (path.len() - 4, path.len(), path.len())
            } else {
                (0, 5, 0)
            };
            let adapter = node.window_adapter().unwrap();
            let caret = |offset, affinity| {
                adapter
                    .renderer()
                    .text_input_cursor_rect_for_byte_offset(input, &node, offset, affinity)
            };
            let left = caret(lo, TextCursorAffinity::NextCharacter);
            let right = caret(hi, TextCursorAffinity::PreviousCharacter);
            let pos = bounds(&node);
            let (x, y, width, height) = (
                pos.0 + left.origin.x,
                pos.1 + left.origin.y,
                right.origin.x - left.origin.x,
                left.size.height,
            );
            check(
                input.text() == path
                    && input.has_focus()
                    && input.selection_anchor_and_cursor() == (at, at),
                "long path and caret offset",
            );
            let word = &path[lo..hi];
            check(
                width > 0.
                    && height > 0.
                    && within(&viewport, &form)
                    && within(&(x, y, width, height), &viewport)
                    && headless::has_text_contrast(
                        (x - 16., y - 8., width + 40., height + 16.),
                        w.window().scale_factor(),
                    ),
                &format!(
                    "{label} shows {word} from {x} to {} in {viewport:?}",
                    x + width
                ),
            );
            if label == "favorite" {
                shot(&out, "folder-path-end");
            }
            if let Some(key) = next {
                headless::press(key);
            }
            true
        }),
    )
}

pub(in crate::e2e::gallery) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("seed distinct workspace paths",Box::new(|app,_,_|{
        let catalog=json!({"providers":{"claude":{"available":true,"supports_resume":true,"label":"Claude","models":[{"id":"opus","label":"Opus"}]}}});
        check(control("/__control/catalog",&catalog).is_ok(),"available backend");
        check(control("/__control/favorite-paths",&json!({"paths":FAVORITES})).is_ok(),"seed five favorites");
        app.engine.borrow_mut().reconnect();
        true
    })));
    stages.push((
        "start an agent",
        Box::new(|app, w, t| {
            if !app.engine.borrow().model_catalog_loaded()
                || app.engine.borrow().connection_state() != "live"
                || t < Duration::from_millis(350)
            {
                return false;
            }
            launch_view::open_start_agent(&app_now(), w, "", "Louisa");
            w.global::<StartAgent>().invoke_backend_chosen(0);
            true
        }),
    ));
    let gallery = out.to_owned();
    stages.push((
        "distinguish similar names",
        Box::new(move |_, w, t| {
            let form = w.global::<StartAgent>();
            if t < Duration::from_millis(600)
                || form.get_favorites().row_count() != 5
                || form.get_suggestions().row_count() != 2
            {
                return false;
            }
            for (i, path) in FAVORITES.iter().enumerate() {
                let id = format!("start-favorite:{i}");
                let Some(b) = element(&id) else {
                    return false;
                };
                let label = b.accessible_label().unwrap_or_default();
                check(
                    b.accessible_description().as_deref() == Some(*path),
                    &format!("full path for {id}"),
                );
                let Some((item, clip)) = target(w, &id) else {
                    return false;
                };
                let size = options::text_size(&item, &label);
                let mut run = None;
                row_overlap_checks::visit(&item, &mut |child| {
                    if child.is_visible()
                        && (child
                            .downcast::<SimpleText>()
                            .is_some_and(|t| t.as_pin_ref().text() == label)
                            || child
                                .downcast::<ComplexText>()
                                .is_some_and(|t| t.as_pin_ref().text() == label))
                    {
                        run = Some(bounds(child));
                    }
                    run.is_some()
                });
                let button = bounds(&item);
                check(
                    size.zip(run).is_some_and(|((width, height), rect)| {
                        width <= rect.2 + 0.5
                            && height <= rect.3 + 0.5
                            && within(&rect, &button)
                            && rect.0 - button.0 >= 18.
                            && button.0 + button.2 - rect.0 - rect.2 >= 9.5
                    }),
                    &format!("full label {label} {size:?} in {run:?} inside {button:?}"),
                );
                check(
                    within(&bounds(&item), &clip),
                    "all five choices fit the tall form",
                );
                if i >= 3 {
                    check(
                        label.ends_with(if i == 3 { "east/client" } else { "west/client" }),
                        &format!("same name identifies the parent: {label}"),
                    );
                }
            }
            shot(&gallery, "folder-01-names");
            let Some((target, _)) = target(w, "start-favorite:4") else {
                return false;
            };
            let (x, y, width, height) = bounds(&target);
            headless::pointer_move(x + width / 2., y + height / 2.);
            true
        }),
    ));
    let header = out.to_owned();
    stages.push((
        "full path on hover",
        Box::new(move |_, _, t| {
            if t < Duration::from_millis(600) {
                return false;
            }
            let tip = element("tooltip-overlay").and_then(|e| e.accessible_label());
            check(
                tip.as_deref() == Some(FAVORITES[4]),
                &format!("the full path on hover {tip:?}"),
            );
            shot(&header, "folder-02-tooltip");
            headless::pointer_exit();
            true
        }),
    ));
    ordering::stages(stages, out);
    stages.push(choose("start-favorite:1"));
    stages.push(edge(out, "favorite", Some(Key::Home)));
    stages.push(edge(out, "Home", Some(Key::End)));
    stages.push(edge(out, "End", None));
    stages.push((
        "resume in the first folder",
        Box::new(|_, w, _| {
            let start = w.global::<StartAgent>();
            check(start.get_can_resume(), "the fixture offers Resume");
            start.invoke_mode_chosen("resume".into());
            true
        }),
    ));
    stages.push((
        "reconnect with a past session selected",
        Box::new(|app, w, _| {
            let start = w.global::<StartAgent>();
            if start.get_past_sessions().row_count() != 1
                || start.get_suggestions().row_count() != 2
            {
                return false;
            }
            start.invoke_past_chosen(0);
            check(start.get_can_start(), "Resume has a selected session");
            app.engine.borrow_mut().reconnect();
            crate::pump();
            true
        }),
    ));
    stages.push((
        "edit the path after a same-Host reconnect",
        Box::new(|app, w, t| {
            let start = w.global::<StartAgent>();
            if t < Duration::from_millis(350)
                || !app.engine.borrow().model_catalog_loaded()
                || start.get_past_sessions().row_count() != 1
                || start.get_suggestions().row_count() != 2
                || start.get_favorites().row_count() != FAVORITES.len()
            {
                return false;
            }
            check(
                start.get_can_start()
                    && start.get_past_current() == 0
                    && start.get_workspace() == FAVORITES[1]
                    && requests("GET", "/favorite-paths").len() == 2,
                "the same Host restores the choices and confirms the selected session",
            );
            headless::press_with(&[Key::Control], "a");
            headless::type_text("/current");
            check(
                start.get_workspace() == "/current"
                    && start.get_suggestions().row_count() == 0
                    && start.get_favorites().row_count() == FAVORITES.len()
                    && start.get_past_sessions().row_count() == 0
                    && !start.get_can_start(),
                "the edit retires old children and history before debounce, retaining favorites",
            );
            true
        }),
    ));
    stages.push((
        "same short names, new workspace",
        Box::new(|_, w, _| {
            let start = w.global::<StartAgent>();
            let Some(child) = start.get_suggestions().row_data(1) else {
                return false;
            };
            let Some(past) = start.get_past_sessions().row_data(0) else {
                return false;
            };
            check(
                child.path == "/current/two" && past.cwd == "/current" && !start.get_can_start(),
                "reused names and session IDs require a new selection",
            );
            start.invoke_past_chosen(0);
            check(
                start.get_can_start(),
                "select a session for the edited workspace",
            );
            true
        }),
    ));
    stages.push((
        "the original backend is no longer offered",
        Box::new(|app, _, _| {
            let catalog = json!({"providers":{"codex":{
                "available":true, "supports_resume":true,"label":"Codex",
                "models":[{"id":"gpt-5","label":"GPT-5"}]
            }}});
            check(
                control("/__control/catalog", &catalog).is_ok(),
                "switch available backend",
            );
            ordering::hold("/agent-model-options", "", true);
            app.engine.borrow_mut().reconnect();
            crate::pump();
            true
        }),
    ));
    stages.push((
        "a slow catalog cannot block the folder lookup",
        Box::new(|app, w, t| {
            let start = w.global::<StartAgent>();
            if t < Duration::from_millis(450)
                || start.get_suggestions().row_count() != 2
                || start.get_favorites().row_count() != FAVORITES.len()
            {
                return false;
            }
            check(
                app.engine.borrow().model_catalog_pending()
                    && start.get_past_sessions().row_count() == 0
                    && !start.get_can_start(),
                "folders work while Resume waits for current capabilities",
            );
            ordering::hold("/agent-model-options", "", false);
            true
        }),
    ));
    stages.push((
        "the replacement backend has its own history",
        Box::new(|app, w, _| {
            let start = w.global::<StartAgent>();
            if !app.engine.borrow().model_catalog_loaded()
                || start.get_past_sessions().row_count() != 1
                || start.get_favorites().row_count() != FAVORITES.len()
            {
                return false;
            }
            let queries = requests("GET", "/past-sessions");
            let backends: Vec<_> = queries
                .iter()
                .filter(|r| r["query"]["cwd"] == "/current")
                .filter_map(|r| r["query"]["backend"].as_str())
                .collect();
            check(
                backends == ["claude", "codex"]
                    && start.get_past_current() == -1
                    && !start.get_can_start(),
                &format!("the replacement backend cannot reuse a session selection {backends:?}"),
            );
            start.invoke_past_chosen(0);
            check(
                start.get_can_start(),
                "select history on the replacement backend",
            );
            true
        }),
    ));
    stages.push(choose("start-favorite:4"));
    stages.push((
        "favorite owns its history",
        Box::new(|_, w, _| {
            let start = w.global::<StartAgent>();
            let Some(past) = start.get_past_sessions().row_data(0) else {
                return false;
            };
            check(
                past.cwd == FAVORITES[4]
                    && !start.get_can_start()
                    && start.get_past_current() == -1,
                "choosing a favorite retires the edited workspace's session",
            );
            start.invoke_mode_chosen("fresh".into());
            true
        }),
    ));
    stages.push(chosen(out, "folder-03-selected", FAVORITES[4].to_owned()));
    stages.push(choose("start-suggestion:1"));
    let cwd = format!("{}/two", FAVORITES[4]);
    stages.push(chosen(out, "folder-04-child", cwd.clone()));
    stages.push((
        "start with this workspace",
        Box::new(|_, _, _| {
            check(click("start-submit"), "press Start");
            true
        }),
    ));
    stages.push((
        "one workspace was submitted",
        Box::new(move |_, _, t| {
            let sent = posts("/agents");
            if sent.is_empty() || t < Duration::from_millis(300) {
                return false;
            }
            check(
                sent.len() == 1
                    && sent[0]["body"]["cwd"] == cwd
                    && sent[0]["body"]["backend"] == "codex"
                    && sent[0]["body"].get("resume_session_id").is_none(),
                &format!("one Start request uses {cwd}"),
            );
            true
        }),
    ));
    stages.push((
        "open another form on the same Host",
        Box::new(|app, w, _| {
            if !w.get_overlay().is_empty() {
                return false;
            }
            ordering::hold("/agent-model-options", "", true);
            app.engine.borrow_mut().reconnect();
            crate::pump();
            launch_view::open_start_agent(&app_now(), w, "", "Nora");
            true
        }),
    ));
    let mut reads = None;
    stages.push((
        "replace the Host during a workspace edit",
        Box::new(move |app, w, t| {
            if let Some(before) = reads {
                if t < Duration::from_millis(600)
                    || app.engine.borrow().server_id() != "replacement"
                    || !app.engine.borrow().model_catalog_loaded()
                {
                    return false;
                }
                check(
                    w.get_overlay() != launch_view::START
                        && requests("GET", "/dirs").len() == before
                        && posts("/agents").len() == 1,
                    "a replacement Host receives neither the previous path nor a launch",
                );
                check(
                    app.engine.borrow().backend_options()
                        == [json!({"id":"codex","label":"Codex"})],
                    "the replacement Host has an observed Codex-only catalog",
                );
                return true;
            }
            let start = w.global::<StartAgent>();
            if start.get_suggestions().row_count() != 2 {
                return false;
            }
            check(
                app.engine.borrow().model_catalog_pending() && start.get_can_start(),
                "Fresh stays available with a known backend while its catalog refreshes",
            );
            ordering::hold("/agent-model-options", "", false);
            reads = Some(requests("GET", "/dirs").len());
            start.set_workspace("/private-to-first-host".into());
            start.invoke_workspace_edited(start.get_workspace());
            check(
                control("/__control/server-id", &json!({"server_id":"replacement"})).is_ok(),
                "replace the Host at the same address",
            );
            app.engine.borrow_mut().reconnect();
            crate::pump();
            false
        }),
    ));
    let mut cached_reads = None;
    stages.push((
        "open Relaunch while the cached Host is being checked",
        Box::new(|app, w, _| {
            check(
                control(
                    "/__control/chat-read-feature",
                    &json!({"enabled":false,"hold":true}),
                )
                .is_ok(),
                "hold the primary identity reply",
            );
            app.engine.borrow_mut().reconnect();
            crate::pump();
            launch_view::open_start_agent(&app_now(), w, "rachel", "Rachel");
            let start = w.global::<StartAgent>();
            check(
                app.engine.borrow().confirmed_server_id().is_none()
                    && start.get_relaunch()
                    && !start.get_can_start(),
                "cached Relaunch waits for its Host",
            );
            true
        }),
    ));
    stages.push((
        "the cached agent belongs to the previous Host",
        Box::new(move |app, w, t| {
            if let Some(before) = cached_reads {
                if t < Duration::from_millis(600) || app.engine.borrow().server_id() != "third" {
                    return false;
                }
                check(
                    w.get_overlay() != launch_view::START
                        && requests("GET", "/favorite-paths").len() == 4
                        && requests("GET", "/dirs").len() == before
                        && posts("/agents").len() == 1,
                    "cached Relaunch closes before any lookup on a different Host",
                );
                return true;
            }
            cached_reads = Some(requests("GET", "/dirs").len());
            let providers = json!({"providers": {"claude":{"label":"Claude","available":true}}});
            check(
                control("/__control/catalog", &providers).is_ok(),
                "the next Host offers only Claude",
            );
            ordering::hold("/agent-model-options", "", true);
            check(
                control("/__control/server-id", &json!({"server_id":"third"})).is_ok(),
                "replace the Host while identification is pending",
            );
            check(
                control("/__control/chat-read-feature", &json!({"enabled":false})).is_ok(),
                "release identification",
            );
            false
        }),
    ));
    stages.push((
        "the replacement Host needs its own provider list",
        Box::new(|app, w, _| {
            launch_view::open_start_agent(&app_now(), w, "", "Nora");
            let start = w.global::<StartAgent>();
            check(
                app.engine.borrow().model_catalog_pending() && !start.get_can_start(),
                "Fresh cannot use the previous Host's available backend",
            );
            start.invoke_start();
            ordering::hold("/agent-model-options", "", false);
            true
        }),
    ));
    stages.push((
        "current providers enable Fresh",
        Box::new(|app, w, t| {
            if t < Duration::from_millis(350) || !app.engine.borrow().model_catalog_loaded() {
                return false;
            }
            let start = w.global::<StartAgent>();
            check(
                w.get_overlay() == launch_view::START
                    && start.get_can_start()
                    && start.get_backend_labels().row_count() == 1
                    && start
                        .get_backend_labels()
                        .row_data(0)
                        .is_some_and(|s| s == "Claude")
                    && start.get_backend_index() == 0
                    && posts("/agents").len() == 1,
                "only the replacement Host's catalog enables Fresh, without submitting",
            );
            start.invoke_cancel();
            true
        }),
    ));
    ordering::relaunch(stages, out);
}
