//! Compact explorer geometry while the last Ctrl+J target becomes a helper.
use std::{cell::Cell, ops::ControlFlow, rc::Rc, time::Duration};

use i_slint_core::{
    accessibility::AccessibleStringProperty,
    item_tree::{ItemRc, ParentItemTraversalMode},
    items::Clip,
    window::WindowInner,
};
use serde_json::json;
use slint::{ComponentHandle, Model};

use crate::e2e::{
    QUEUED_BEFORE, Rect, Stage, WIDTH_BEFORE, app_now, check, compact_marks, control, explorer_row,
    labelled, native_ui_checks, rect, shot, width_before, within,
};
use crate::{AppWindow, Look, headless};

// The sidebar clips the header and list. Its laid-out bounds can disagree
// with the requested width if a child introduces an intrinsic minimum.
fn sidebar(window: &AppWindow) -> Option<Rect> {
    let root = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let header = root.visit_descendants(|item| {
        if item.accessible_string_property(AccessibleStringProperty::Id)
            .is_some_and(|id| id == "sidebar-new-chat")
        {
            ControlFlow::Break(item.clone())
        } else {
            ControlFlow::Continue(())
        }
    })?;
    let mut parent = header.parent_item(ParentItemTraversalMode::StopAtPopups);
    while let Some(item) = parent {
        if item.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()) {
            let g = item.geometry();
            let p = item.map_to_window(g.origin);
            return Some((p.x, p.y, g.size.width, g.size.height));
        }
        parent = item.parent_item(ParentItemTraversalMode::StopAtPopups);
    }
    None
}

// A queued badge can move the panel across the responsive gutter boundary.
fn list_inset(window: &AppWindow, width: f32) -> f32 {
    let keyboard = window.global::<Look>().get_keyboard_focus();
    let design = window.global::<crate::Design>();
    if !keyboard && design.get_ruled() {
        0.
    } else if !keyboard && !design.get_slot() && design.get_glass() {
        4.
    } else if width < 180. {
        6.
    } else {
        8.
    }
}

fn geometry(window: &AppWindow, who: &str, expected: f32, phase: &str) -> Rect {
    let panel = sidebar(window).unwrap_or_default();
    let row = explorer_row(who).unwrap_or_default();
    let width = window.get_explorer_compact_width();
    let inset = list_inset(window, width);
    check(
        window.get_explorer_compact() && window.get_sidebar_visible()
            && width == expected && (panel.2 - expected).abs() <= 1.0
            && row.2 > 0.0 && row.3 > 0.0 && within(&row, &panel)
            && (row.0 - panel.0 - inset).abs() <= 0.5
            && (panel.0 + panel.2 - row.0 - row.2 - inset).abs() <= 0.5,
        &format!("{phase}: expected {expected}px, requested {width}px, sidebar {panel:?}, {who} {row:?}"),
    );
    row
}

fn work_fits(row: Rect, idle: Rect, phase: &str) {
    let marks = compact_marks();
    let name = native_ui_checks::element("sidebar-name:rachel").as_ref().map(rect);
    let mut right = name.map_or(f32::INFINITY, |r| r.0 + r.2);
    let fits = marks.iter().all(|mark| {
        let (x, y, w, h) = mark.2;
        let fits = w > 0.0 && h > 0.0 && right <= x && x >= row.0 && x + w <= row.0 + row.2
            && y >= row.1 && y + h <= row.1 + row.3;
        right = x + w;
        fits
    });
    check(
        row.3 == idle.3 && name.is_some_and(|n| within(&n, &row)) && !marks.is_empty() && fits,
        &format!("{phase}: marks fit after the name without growing the row: idle {idle:?}, row {row:?}, name {name:?}, marks {marks:?}"),
    );
}

fn start_work(processes: bool, suffix: &str) {
    let helper = json!({"session": "mike", "set": {"role": "helper", "parent_agent_id": "a1", "helper_state": "working"}});
    let sent = control("/__control/agent", &helper).and_then(|()| {
        if !processes {
            return Ok(());
        }
        // Two processes and the helper's mirror job, counted only once.
        let job = |id: &str, kind: &str, title: &str| json!({
            "job_id": format!("{id}{suffix}"), "agent_id": "a1", "session": "rachel",
            "status": "running", "kind": kind, "title": title
        });
        let watch = job("w1", "watch", "Watch the build");
        let jobs = json!({
            "jobs": [watch, job("w2", "watch", "Tail the logs"), job("h1", "sub-agent", "Mike")],
            "event": {"type": "background-job-updated", "job": watch}
        });
        control("/__control/jobs", &jobs)
    });
    check(sent.is_ok(), &format!("Rachel starts a helper (processes={processes}): {sent:?}"));
}

pub(super) fn exercise(stages: &mut Vec<Stage>, out: String) {
    // Finish in the original fixture's mode with both marks still live for
    // the process popover, theme shots and completion checks.
    for mode in ["keyboard", "standard"] {
        for density in ["compact", "spacious", "comfortable"] {
            exercise_case(stages, mode, density, out.clone());
        }
    }
}

fn exercise_case(stages: &mut Vec<Stage>, mode: &'static str, density: &'static str, out: String) {
    let pointer = density == "spacious";
    let processes = mode == "standard" && density == "comfortable";
    let expected_marks = if processes { 2 } else { 1 };
    let idle = Rc::new(Cell::new(Rect::default()));
    let before = idle.clone();
    let held = idle.clone();

    stages.push(("configure compact explorer", Box::new(move |_, w, _| {
        if !w.get_explorer_compact() || w.get_chats().row_count() != 2
            || !compact_marks().is_empty()
        {
            return false;
        }
        let app = app_now();
        if w.global::<Look>().get_keyboard_focus() != (mode == "keyboard") {
            crate::look::set_pref(&app, w, "interactionmode", mode);
        }
        crate::look::set_pref(&app, w, "density", density);
        // Changing keyboard chrome invalidates the cached width. Show All
        // to initialize it from the queued rows before testing a hold.
        w.invoke_choose_scope("all".into());
        if !pointer {
            w.invoke_focus_sidebar();
        }
        true
    })));

    stages.push(("hold compact explorer", Box::new(move |app, w, elapsed| {
        if elapsed < Duration::from_millis(300) {
            return false;
        }
        let Some(row) = explorer_row("Rachel") else { return false };
        if pointer && !w.get_sidebar_pointer_in_list() {
            headless::pointer_move(row.0 + row.2 / 2.0, row.1 + row.3 / 2.0);
            return false;
        }
        if !app.list_frozen.get() || !w.get_sidebar_list_held() || !app.compact_width_initialized.get() {
            return false;
        }
        let look = w.global::<Look>();
        let pad = look.get_density_pad();
        let density_applied = match density {
            "compact" => pad < 0.0,
            "spacious" => pad > 0.0,
            _ => pad == 0.0,
        };
        check(
            look.get_keyboard_focus() == (mode == "keyboard") && density_applied
                && w.get_sidebar_focused() != pointer && w.get_sidebar_pointer_in_list() == pointer,
            &format!("{mode}/{density}: compact explorer held by pointer={pointer}, density pad {pad}"),
        );
        let width = w.get_explorer_compact_width();
        check((120.0..320.0).contains(&width), &format!("the compact explorer narrows to an average row: {width}px"));
        check(compact_marks().is_empty(), "nothing runs, so no compact row shows a work mark");
        before.set(geometry(w, "Rachel", width, "idle"));
        WIDTH_BEFORE.with(|v| v.set(width));
        let queued = w.get_chats().iter().any(|c| c.session == "mike" && c.queue == 1);
        QUEUED_BEFORE.with(|v| v.set(queued));
        let badge = labelled("Next attention, number 1");
        let mike = explorer_row("Mike").unwrap_or_default();
        check(queued && mike.2 > 0.0 && mike.3 > 0.0
            && look.get_show_attention_numbers() == (mode == "keyboard")
            && badge.is_some() == look.get_show_attention_numbers()
            && badge.is_none_or(|b| b.3 > 0.0 && within(&b, &mike)),
            &format!("{mode}/{density}: Mike is next in the queue, badge {badge:?}, row {mike:?}"));
        // Reserve the complete portrait, including its Story ring and
        // the selection inset, before the work marks or badge arrive.
        let art = w.global::<crate::AvatarArt>();
        let design = w.global::<crate::Design>();
        let inset = if look.get_keyboard_focus() || design.get_ruled() {
            0.
        } else if design.get_slot() {
            2.
        } else if design.get_glass() {
            4.
        } else {
            1.
        };
        let ring = art.get_ring_clearance() + inset;
        let expected = (art.get_compact() + 2. * ring.max(design.get_gap() / 2. + pad))
            .max(design.get_row_height() + 2. * pad);
        check((row.3 - expected).abs() <= 0.5,
            &format!("{mode}/{density} compact row reserves {expected}px before work starts, got {row:?}"));
        if processes {
            shot(&out, "sidebar-02-compact");
        }
        start_work(processes, "");
        true
    })));

    stages.push(("compact marks while held", Box::new(move |app, w, elapsed| {
        let marks = compact_marks();
        if elapsed < Duration::from_millis(300) || marks.len() != expected_marks
            || marks[0].0 != "compact-helpers" || marks[0].1 != "1"
            || w.get_chats().iter().any(|c| c.queue > 0)
        {
            return false;
        }
        let phase = format!("{mode}/{density} held");
        let row = geometry(w, "Rachel", width_before(), &phase);
        check(app.list_frozen.get() && w.get_sidebar_list_held()
            && w.get_sidebar_focused() != pointer && w.get_sidebar_pointer_in_list() == pointer
            && row == held.get() && labelled("Next attention, number 1").is_none(),
            &format!("{phase}: the queue number disappears without moving Rachel"));
        work_fits(row, held.get(), &phase);
        if pointer {
            let (width, height, scale) = headless::size_from_env();
            headless::pointer_move(width as f32 / scale - 60.0, height as f32 / scale / 2.0);
        } else {
            app.focus_composer();
        }
        true
    })));

    stages.push(("compact marks after release", Box::new(move |app, w, elapsed| {
        if w.get_sidebar_list_held() || app.list_frozen.get() || elapsed < Duration::from_millis(200) {
            return false;
        }
        // Both names remain, so only the queue reservation changes.
        // Standard mode also reserves it when the number is hidden.
        let phase = format!("{mode}/{density} released");
        check(QUEUED_BEFORE.with(Cell::get) && w.get_chats().row_count() == 2
            && w.get_chats().iter().all(|c| c.queue == 0),
            &format!("{phase}: both rows remain and the queue is empty"));
        let row = geometry(w, "Rachel", width_before() - 22.0, &phase);
        let released = idle.get().2 - row.2;
        let gutters = 2. * (list_inset(w, width_before()) - list_inset(w, w.get_explorer_compact_width()));
        check((released + gutters - 22.0).abs() <= 1.0,
            &format!("{phase}: the compact row and gutters return 22px ({released}px row, {gutters}px gutters)"));
        work_fits(row, idle.get(), &phase);
        if !processes {
            let back = json!({"session": "mike", "set": {"role": "agent", "parent_agent_id": "", "helper_state": ""}});
            check(control("/__control/agent", &back).is_ok(), "Mike returns to the queue");
        }
        true
    })));
}

// The fixture uses the medium 40px portrait and 100% chrome. Its
// declared group floor and the separate queue slot are both observable.
const SHORT_WIDTH: f32 = 190.;

pub(super) fn decision_indicator(stages: &mut Vec<Stage>, out: String) {
    use i_slint_backend_testing::AccessibleRole;

    stages.push(("pending sidebar decision", Box::new(|_, _, _| {
        check(control("/__control/attention", &json!({"items": [{
            "decision_id": "sidebar-decision", "session": "rachel",
            "title": "Pick a date", "status": "pending"
        }]})).is_ok(), "Rachel has a pending decision");
        true
    })));
    for theme in ["obsidian-frost-dark", "studio-light"] {
        let out = out.clone();
        let mut started = false;
        stages.push((theme, Box::new(move |app, w, elapsed| {
            if !started {
                app.engine.borrow_mut().set_reading_theme(theme);
                crate::pump();
                started = true;
                return false;
            }
            if elapsed < Duration::from_millis(400)
                || !w.get_chats().iter().any(|r| r.session == "rachel" && r.needs_decision)
            {
                return false;
            }
            let icon = native_ui_checks::element("fleet-issue:rachel");
            check(icon.as_ref().is_some_and(|e| {
                e.accessible_role() == Some(AccessibleRole::Image)
                    && e.accessible_label().is_some_and(|label| label == "Decision")
            }), "the decision indicator is announced as an image labelled Decision");
            let name = native_ui_checks::element("sidebar-name:rachel").as_ref().map(rect);
            let inline = matches!((icon.as_ref().map(rect), name, explorer_row("Rachel")),
                (Some(icon), Some(name), Some(row)) if icon.2 > 0. && within(&icon, &row)
                    && icon.0 + icon.2 <= name.0
                    && ((icon.1 + icon.3 / 2.) - (name.1 + name.3 / 2.)).abs() <= 1.);
            check(w.get_explorer_compact() && inline, "the question mark fits beside the name in the compact row");
            shot(&out, &format!("sidebar-decision-{theme}"));
            true
        })));
    }
}

fn short_row(app: &crate::App, w: &AppWindow, out: &str, shot: &str, width: f32, idle: Rect) {
    let row = geometry(w, "W", width, shot);
    work_fits(row, idle, shot);
    let name = native_ui_checks::element("sidebar-name:rachel").as_ref().map(rect);
    check(name.is_some_and(|n| n.2 >= 15. * w.global::<Look>().get_unit()),
        &format!("{shot}: a full letter fits beside both marks: {name:?}"));
    let marks = compact_marks();
    let labels: Vec<_> = marks.iter().map(|(id, n, _)| (id.as_str(), n.as_str())).collect();
    check(labels == [("compact-helpers", "1"), ("compact-processes", "2")],
        &format!("{shot}: one helper and two jobs {labels:?}"));
    let spinner = native_ui_checks::element("sidebar-busy:rachel").as_ref().map(rect);
    check(spinner.is_some_and(|r| within(&r, &row) && marks.iter().all(|m| m.2.0 + m.2.2 < r.0)
        && crate::e2e::chrome_layout_checks::working_arc(&headless::frame_rgb(), r,
            w.window().scale_factor(), w.global::<crate::Palette>().get_accent())),
        &format!("{shot}: spinner {spinner:?} fits after both counts in {row:?}"));
    super::transition::record(w, out, shot, &app.active_id());
}

/// Freeze a short-name list before work starts, then inspect it again
/// at the actual queue-free width after Mike becomes a helper.
pub(super) fn short_names(stages: &mut Vec<Stage>, out: String) {
    let idle = Rc::new(Cell::new((Rect::default(), 0.)));
    let before = idle.clone();
    let held = idle.clone();
    let held_out = out.clone();
    let keyed_out = out.clone();
    stages.push(("one-letter compact names", Box::new(|app, w, _| {
        headless::pointer_exit();
        crate::look::set_pref(&app_now(), w, "compactexplorer", "on");
        app.engine.borrow_mut().set_reading_theme("obsidian-frost-dark");
        app.engine.borrow_mut().select("rachel");
        crate::pump();
        app.focus_composer();
        w.invoke_choose_scope("all".into());
        for (session, name) in [("rachel", "W"), ("mike", "I")] {
            let change = json!({"session":session, "set":{"persona":name,"busy":false,
                "latest_state":"idle","unread":false,"last_message":"Short name"}});
            check(control("/__control/agent", &change).is_ok(), "the Host supplies a short name");
        }
        true
    })));
    stages.push(("hold the short-name list", Box::new(move |app, w, elapsed| {
        let names: Vec<_> = w.get_chats().iter().map(|c| (c.session, c.name, c.queue)).collect();
        if !w.get_explorer_compact() || names.len() != 2
            || !names.iter().any(|(id, name, _)| id.as_str() == "rachel" && name.as_str() == "W")
            || !names.iter().any(|(id, name, _)| id.as_str() == "mike" && name.as_str() == "I")
            || !compact_marks().is_empty() || elapsed < Duration::from_millis(400)
        {
            if elapsed > Duration::from_secs(3) {
                eprintln!("waiting for short names: {names:?}, compact {}, marks {:?}", w.get_explorer_compact(), compact_marks());
            }
            return false;
        }
        let Some(row) = explorer_row("W") else { return false };
        if !w.get_sidebar_pointer_in_list() {
            headless::pointer_move(row.0 + row.2 / 2., row.1 + row.3 / 2.);
            return false;
        }
        if !app.list_frozen.get() { return false; }
        let width = SHORT_WIDTH + if names.iter().any(|(_, _, n)| *n > 0) { 22. } else { 0. };
        eprintln!("short names before work: {names:?}, row {row:?}");
        before.set((geometry(w, "W", width, "short idle"), width));
        start_work(true, "-short");
        let working = json!({"session":"rachel","set":{"busy":true,"latest_state":"working"}});
        check(control("/__control/agent", &working).is_ok(), "W is busy alongside both job counts");
        true
    })));
    stages.push(("short name with helper and jobs", Box::new(move |app, w, elapsed| {
        if compact_marks().len() != 2 || elapsed < Duration::from_millis(450)
            || !w.get_chats().iter().any(|r| r.session == "rachel" && r.fold_count == 1 && r.busy)
        {
            return false;
        }
        let (idle, width) = held.get();
        let row = explorer_row("W").unwrap_or_default();
        check(app.list_frozen.get() && w.get_sidebar_pointer_in_list() && row == idle,
            &format!("the short row stays fixed as the helper and jobs arrive: {idle:?} to {row:?}"));
        short_row(app, w, &held_out, "sidebar-10-short-held", width, idle);
        headless::pointer_exit();
        true
    })));
    stages.push(("paint the short name at the released width", Box::new(move |app, w, elapsed| {
        if w.get_sidebar_list_held() || app.list_frozen.get() || elapsed < Duration::from_millis(400)
            || w.get_chats().iter().any(|c| c.queue > 0)
        {
            return false;
        }
        short_row(app, w, &out, "sidebar-11-short-released", SHORT_WIDTH, idle.get().0);
        crate::look::set_pref(&app_now(), w, "interactionmode", "keyboard");
        w.invoke_choose_scope("all".into());
        w.invoke_focus_sidebar();
        w.set_sidebar_cursor("rachel".into());
        true
    })));
    stages.push(("busy keyboard cursor with two job counts", Box::new(move |app, w, elapsed| {
        if !w.get_sidebar_focused() || w.get_sidebar_cursor() != "rachel"
            || !w.global::<Look>().get_keyboard_focus() || elapsed < Duration::from_millis(650)
        {
            return false;
        }
        let row = explorer_row("W").expect("W remains on the keyboard cursor");
        short_row(app, w, &keyed_out, "sidebar-12-short-cursor", SHORT_WIDTH, row);
        crate::look::set_pref(&app_now(), w, "interactionmode", "standard");
        app.focus_composer();
        true
    })));
}

// Exercise the shared rail and both states of the disclosure with real
// roster changes. The working parent also has an unread notification.
pub(super) fn helper_rail(stages: &mut Vec<Stage>, out: String) {
    stages.push(("busy parent beside a plain row", Box::new(|_, _, _| {
        let send = |path, body| check(control(path, &body).is_ok(), &format!("fixture: {body}"));
        send("/__control/jobs", json!({"jobs":[], "event":{"type":"background-job-updated",
            "job":{"job_id":"w1-short","agent_id":"a1","status":"completed"}}}));
        send("/__control/agent", json!({"session":"rachel","set":{"persona":"Rachel","busy":false,"latest_state":"idle"}}));
        send("/__control/agent", json!({"session":"mike","set":{"persona":"Mike","role":"agent",
            "parent_agent_id":"","helper_state":"","busy":true,"latest_state":"working"}}));
        for name in ["Anna", "Ben", "Chris"] {
            let session = name.to_lowercase();
            send("/__control/add-agent", json!({"session":session,"persona":name,"announce":false}));
            send("/__control/agent", json!({"session":session,"set":{"role":"helper",
                "parent_agent_id":"a2","helper_state":"running","busy":true}}));
        }
        true
    })));
    stages.push(("news during work", Box::new(|_, w, _| {
        if !w.get_chats().iter().any(|r| r.session == "mike" && r.busy && r.fold_count == 3) {
            return false;
        }
        let news = json!({"type":"user-notification","session":"mike","persona":"Mike","preview":"news"});
        check(control("/__control/event", &news).is_ok(), "Mike has news during work");
        true
    })));
    for (theme, folded) in [("lemon-pop", true), ("obsidian-frost-dark", false)] {
        let folder = out.clone();
        let mut started = false;
        stages.push((theme, Box::new(move |app, w, elapsed| {
            if !started {
                app.engine.borrow_mut().set_reading_theme(theme);
                crate::pump();
                started = true;
                return false;
            }
            if elapsed < Duration::from_millis(600) || app.engine.borrow().reading_theme() != theme
                || !w.get_chats().iter().any(|r| r.session == "mike" && r.busy && r.unread
                    && r.running_helpers == 3 && r.folded == folded)
            {
                return false;
            }
            let area = |id| native_ui_checks::element(id).as_ref().map(rect);
            let plain = area("sidebar-avatar:rachel");
            let parent = area("sidebar-avatar:mike");
            check(matches!((plain, parent), (Some(a), Some(b)) if a.0 == b.0),
                &format!("{theme}: same avatar rail {plain:?} and {parent:?}"));
            let fold = area("fold-helpers:mike");
            let spinner = native_ui_checks::element("sidebar-busy:mike");
            let mark = spinner.as_ref().map(rect);
            let color = w.global::<crate::Palette>().get_accent();
            let scale = w.window().scale_factor();
            check(spinner.is_some_and(|e| e.accessible_label().as_deref() == Some("Working")
                    && e.accessible_description().as_deref() == Some("Mike"))
                && mark.is_some_and(|r| crate::e2e::chrome_layout_checks::working_arc(
                    &headless::frame_rgb(), r, scale, color)),
                &format!("{theme}: Working is an accessible hollow spinner at {mark:?}"));
            let count = compact_marks().into_iter().find(|m| m.0 == "compact-helpers" && m.1 == "3");
            check(matches!((&count, fold, mark), (Some(m), Some(f), Some(p))
                    if within(&m.2, &f) && f.0 + f.2 <= p.0),
                &format!("{theme}: count {count:?} inside toggle {fold:?} before spinner {mark:?}"));
            let row = native_ui_checks::element("sidebar-row:mike").unwrap();
            let dots = i_slint_backend_testing::ElementQuery::from_root(w)
                .match_predicate(|e| e.type_name().is_some_and(|name| name == "UnreadDot"))
                .find_all();
            check(row.accessible_description().is_some_and(|s| s.contains("Unread messages"))
                    && !dots.iter().any(|dot| within(&rect(dot), &rect(&row))),
                "the busy row announces unread without drawing a second dot");
            shot(&folder, theme);
            if folded {
                if let Some((_, _, (x, y, width, height))) = count {
                    headless::click(x + width / 2., y + height / 2.);
                }
            } else {
                check(matches!((area("sidebar-avatar:anna"), parent), (Some(a), Some(b)) if a.0 > b.0),
                    "clicking the count reveals an indented helper");
            }
            true
        })));
    }
    // Mike stays unread. Only the working arc should turn, freeze and
    // finally give way to the solid unread dot without moving the toggle.
    let center = Rc::new(Cell::new(0.));
    for moving in [true, false] {
        let center = center.clone();
        let mut sample = None;
        let folder = out.clone();
        stages.push(("working arc motion", Box::new(move |_, w, elapsed| {
            let Some(mark) = native_ui_checks::element("sidebar-busy:mike").as_ref().map(rect)
                else { return false };
            if elapsed < Duration::from_millis(350) { return false; }
            let scale = w.window().scale_factor();
            let current = headless::frame_ink(mark, scale);
            let Some((start, first)) = &sample else {
                sample = Some((elapsed, current));
                return false;
            };
            if elapsed < *start + Duration::from_millis(200) { return false; }
            let changed = current != *first;
            if moving && !changed && elapsed < Duration::from_secs(2) { return false; }
            check(crate::e2e::spinners(moving).iter().any(|s| within(s, &mark))
                && !current.is_empty() && changed == moving,
                &format!("working spinner turning={moving}, ink changed={changed}"));
            if moving {
                crate::look::set_pref(&app_now(), w, "reducedmotion", "on");
            } else {
                center.set(mark.0 + mark.2 / 2.);
                check(crate::e2e::chrome_layout_checks::working_arc(&headless::frame_rgb(),
                    mark, scale, w.global::<crate::Palette>().get_accent()), "the resting arc stays hollow");
                shot(&folder, "sidebar-still");
                let idle = json!({"session":"mike","set":{"busy":false,"latest_state":"idle"}});
                check(control("/__control/agent", &idle).is_ok(), "Mike finishes with unread news");
            }
            true
        })));
    }
    stages.push(("idle with news", Box::new(move |_, w, elapsed| {
        if elapsed < Duration::from_millis(400)
            || !w.get_chats().iter().any(|r| r.session == "mike" && !r.busy && r.unread) {
            return false;
        }
        let mike = native_ui_checks::element("sidebar-row:mike").as_ref().map(rect);
        let dot = i_slint_backend_testing::ElementQuery::from_root(w)
            .match_predicate(move |e| e.type_name().is_some_and(|name| name == "UnreadDot")
                && mike.is_some_and(|row| within(&rect(e), &row)))
            .find_first().as_ref().map(rect);
        let accent = w.global::<crate::Palette>().get_accent();
        let ink = [accent.red(), accent.green(), accent.blue()];
        let px = |v: f32| (v * w.window().scale_factor()).round() as u32;
        check(native_ui_checks::element("sidebar-busy:mike").is_none()
            && dot.is_some_and(|(x,y,width,height)| {
                let cx = x + width / 2.;
                (cx - center.get()).abs() <= 0.5 && width == 8. && height == width
                    && headless::frame_rgb().get_pixel_checked(px(cx),px(y+height/2.)).is_some_and(|p| p.0 == ink)
            }), &format!("the idle unread dot has a solid accent center at {dot:?}, slot {}",center.get()));
        shot(&out, "sidebar-unread");
        crate::look::set_pref(&app_now(), w, "reducedmotion", "off");
        true
    })));
}
