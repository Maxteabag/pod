use super::*;

/// `--check updates --out DIR`: a running job shows in its chat's row and
/// process popover (Escape / click outside close it), Ctrl+2 opens the
/// Updates, a decision resolves, a job cancels, F5 reloads, a report
/// opens and closes, Escape and the rail switch surfaces, and Ctrl+J opens
/// the next chat that wants the user.
pub(super) fn updates_check(out: String) {
    use slint::platform::Key;
    let (out1, out2, out3, out5, out6, out4) = (out.clone(), out.clone(), out.clone(), out.clone(), out.clone(), out);
    let after_typing = out4.clone();
    let spinner_theme: Rc<RefCell<String>> = Rc::default();
    let spinner_theme2 = spinner_theme.clone();
    let attention_gets = Rc::new(Cell::new(0usize));
    let gets = attention_gets.clone();
    let stages: Vec<Stage> = vec![
        ("ready", Box::new(|app, _window, _| {
            let open = app.engine.borrow().conversation("rachel").is_some_and(|c| !c.rows().is_empty());
            if !open || !report().composer_focused {
                return false;
            }
            let decision = |id: &str, title: &str, question: &str, context: &str, yes: &str, no: &str, revision: i64| serde_json::json!({
                "id": id, "decision_id": id, "session": "mike", "agent_name": "Mike", "kind": "decision", "title": title,
                "question": question, "context": context, "yes_label": yes, "no_label": no, "revision": revision});
            let items = serde_json::json!({"items": [
                decision("d1", "Deploy to production?", "The release branch is green. Ship it to production now?",
                         "All 214 tests pass; the canary has run for 30 minutes.", "Deploy", "Hold", 3),
                decision("d2", "Rotate the API key?", "The staging key expires on Friday.", "", "Yes", "No", 1)]});
            let now = chrono::Utc::now().timestamp_millis();
            let job = serde_json::json!({"job_id": "j1", "agent_id": "a1", "session": "rachel", "status": "running", "kind": "watch",
                "title": "Index the docs", "detail": "12 of 48 files", "metadata": {"completed": 12, "total": 48},
                "started_at": now - 95_000, "heartbeat_at": now - 4_000, "updated_at": now});
            let jobs = serde_json::json!({"jobs": [job], "event": {"type": "background-job-updated", "job": job}});
            let sent = control("/__control/attention", &items).and_then(|()| control("/__control/jobs", &jobs));
            check(sent.is_ok(), &format!("the fake Host takes the attention items and the job: {sent:?}"));
            true
        })),
        ("job listed", Box::new(|app, window, _| {
            let row = window.get_chats().iter().find(|r| r.session == "rachel");
            if app.engine.borrow().background_jobs().len() != 1 || !row.as_ref().is_some_and(|r| r.jobs == 1) || window.get_attention() != 2 {
                return false;
            }
            let Some(work) = native_ui_checks::element("show-work:rachel") else { return false };
            check(true, "the job shows in Rachel's row and the rail counts two decisions");
            let count = native_ui_checks::element("sidebar-work-count:rachel").and_then(|e| e.accessible_value());
            check(count.as_deref() == Some("1") && work.accessible_description().as_deref() == Some("1 background job running"),
                "Rachel's work disclosure shows and describes the one running job");
            check(spinners(true).is_empty() && spinners(false).is_empty(), "the sidebar work count stays still");
            check(native_ui_checks::click("show-work:rachel"), "click Rachel's work disclosure");
            let jobs: Vec<crate::ProcessJob> = window.global::<crate::ProcessesBridge>().get_jobs().iter().collect();
            check(window.get_overlay() == "processes", "clicking the row's indicator opens the process popover");
            check(
                jobs.len() == 1 && jobs[0].title == "Index the docs" && jobs[0].detail == "12 of 48 files" && jobs[0].silence.is_empty(),
                &format!("it lists the job with its detail, and nothing about silence: {:?}", jobs.first().map(|j| (j.detail.clone(), j.silence.clone()))),
            );
            true
        })),
        ("popover drawn", Box::new(move |_, _window, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            check(spinners(true).len() == 1, &format!("the popover's job turns one spinner: {} turning", spinners(true).len()));
            shot(&out1, "updates-01-processes");
            headless::press(Key::Escape);
            true
        })),
        ("popover closed", Box::new(|_, window, elapsed| {
            // The composer takes the keyboard back a frame after the close.
            if !window.get_overlay().is_empty() || (!report().composer_focused && elapsed < Duration::from_secs(2)) {
                return false;
            }
            check(report().composer_focused, "Escape closes the popover; the composer has the keyboard back");
            window.global::<crate::ProcessesBridge>().invoke_show("rachel".into(), 330.0, 60.0);
            click_at(window, 1100.0, 700.0);
            check(window.get_overlay().is_empty(), "a click outside closes it too");
            true
        })),
        ("chat again", Box::new(|_, _window, elapsed| {
            if !report().composer_focused || elapsed < Duration::from_millis(200) {
                return false;
            }
            headless::press_with(&[Key::Control], "2");
            true
        })),
        ("open", Box::new(|app, window, elapsed| {
            let engine = app.engine.borrow();
            let updates = window.global::<crate::UpdatesBridge>();
            let loaded = !engine.updates_loading() && engine.update_artifacts().len() == 4 && updates.get_attention().row_count() == 2;
            if window.get_surface() != "updates" || !loaded || elapsed < Duration::from_millis(300) {
                return false;
            }
            check(window.get_updates_focused() && crate::e2e::key_scope(window) == "updates", &format!("Ctrl+2 opens the Updates with the keyboard in them ({}, {})", window.get_updates_focused(), crate::e2e::key_scope(window)));
            let jobs: Vec<crate::JobView> = updates.get_jobs().iter().collect();
            check(jobs.len() == 1 && jobs[0].active && (jobs[0].progress - 0.25).abs() < 0.01 && jobs[0].status.is_empty(), "the job shows running with its progress");
            let artifacts: Vec<crate::ArtifactView> = updates.get_artifacts().iter().collect();
            check(artifacts[0].kind == "Artifact" && updates.get_active_jobs() == 1, "a generic publication and one active job");
            check(updates.get_attention().iter().all(|d| d.meta == "Mike"), "no duplicate session name");
            check(artifacts.iter().all(|a| a.outcome.is_empty()), "no outcome label for artifacts without a status");
            check(
                artifacts.iter().filter(|a| a.readable).count() == 2 && artifacts[1].title == "Findings" && artifacts[1].kind == "Document",
                "the artifacts list, the document and the page readable",
            );
            true
        })),
        ("spinning", Box::new(move |_, _window, elapsed| {
            if spinners(true).len() != 1 {
                return elapsed > Duration::from_secs(3) && {
                    check(false, &format!("the running job turns one spinner in Updates: {} turning", spinners(true).len()));
                    live_checks::mark();
                    true
                };
            }
            // The page's cards and buttons spring into place as it opens
            // (GlassArrival, 285 ms). Count the spinner's frames after that.
            if elapsed < Duration::from_millis(600) {
                return false;
            }
            check(true, "the running job turns one spinner in Updates");
            headless::pace(headless::Pacing { partial: true, hz: 0 });
            live_checks::mark();
            true
        })),
        ("spinner frames", Box::new(move |app, _window, elapsed| {
            if elapsed < Duration::from_millis(1200) {
                return false;
            }
            let fps = live_checks::painted_since_mark();
            let (_, cpu, over) = live_checks::since_mark();
            headless::pace(headless::Pacing::default());
            // The shared clock turns spinners ten times a second (motion.rs).
            check(fps > live_checks::NO_SHIMMER_FPS && fps <= 13.0, &format!("the spinners turn, at most ten times a second: {fps:.0} frames/s, CPU {cpu:.0}% over {over:.1?}"));
            shot(&out5, "updates-03-spinner-terminal");
            *spinner_theme.borrow_mut() = app.engine.borrow().reading_theme();
            app.engine.borrow_mut().set_reading_theme("word");
            crate::pump();
            true
        })),
        ("spinner word", Box::new(move |app, _window, elapsed| {
            if elapsed < Duration::from_millis(600) {
                return false;
            }
            check(spinners(true).len() == 1, "the job spinner turns in Word too");
            shot(&out6, "updates-04-spinner-word");
            let theme = spinner_theme2.borrow().clone();
            app.engine.borrow_mut().set_reading_theme(&theme);
            crate::pump();
            live_checks::set_reduced_motion(true);
            true
        })),
        ("spinner still", Box::new(move |_, _window, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            check(spinners(true).is_empty() && spinners(false).len() == 1, &format!("Reduce Motion: the job spinner stands still ({} still)", spinners(false).len()));
            live_checks::mark();
            true
        })),
        ("still frames", Box::new(move |_, _window, elapsed| {
            if elapsed < Duration::from_millis(1500) {
                return false;
            }
            let (fps, cpu, over) = live_checks::since_mark();
            check(fps <= live_checks::NO_SHIMMER_FPS, &format!("and draw no frames for it: {fps:.1} frames/s, CPU {cpu:.0}% over {over:.1?}"));
            live_checks::set_reduced_motion(false);
            crate::platform::desktop::set_shown(&crate::window().expect("window"), false);
            true
        })),
        ("spinner hidden", Box::new(move |_, _window, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            check(spinners(true).is_empty(), "a covered window turns no spinner");
            live_checks::mark();
            true
        })),
        ("hidden frames", Box::new(move |_, _window, elapsed| {
            if elapsed < Duration::from_millis(1500) {
                return false;
            }
            let (fps, cpu, over) = live_checks::since_mark();
            check(fps <= live_checks::NO_SHIMMER_FPS, &format!("nor draws frames for it: {fps:.1} frames/s, CPU {cpu:.0}% over {over:.1?}"));
            crate::platform::desktop::set_shown(&crate::window().expect("window"), true);
            true
        })),
        ("spinner back", Box::new(move |_, _window, elapsed| {
            if spinners(true).len() != 1 {
                return elapsed > Duration::from_secs(3) && {
                    check(false, "the job spinner resumes when visible");
                    true
                };
            }
            check(true, "the job spinner resumes when visible");
            true
        })),
        ("filter jobs", Box::new(|_, _, _| {
            check(native_ui_checks::click("updates-filter-jobs"), "show jobs alone");
            true
        })),
        ("filtered keyboard", Box::new(|_, window, _| {
            let updates = window.global::<crate::UpdatesBridge>();
            headless::press(Key::End);
            check(updates.get_selected_artifact() == -1, "hidden artifacts cannot be selected");
            check(native_ui_checks::click("updates-filter-artifacts"), "show publications");
            true
        })),
        ("artifact keyboard", Box::new(|_, window, _| {
            headless::press(Key::Home);
            check(window.global::<crate::UpdatesBridge>().get_selected_artifact() == 0, "Home selects the first visible artifact");
            check(native_ui_checks::click("updates-filter-all"), "restore all sections");
            true
        })),
        ("drawn", Box::new(move |_, window, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            shot(&out2, "updates-02-panel");
            let updates = window.global::<crate::UpdatesBridge>();
            updates.invoke_resolve_decision("d1".into(), "yes".into(), 3);
            check(updates.get_attention().row_data(0).is_some_and(|d| d.pending), "a decision being resolved shows it");
            true
        })),
        ("resolved", Box::new(|_, window, _| {
            let updates = window.global::<crate::UpdatesBridge>();
            if updates.get_attention().row_count() != 1 || window.get_attention() != 1 {
                return false;
            }
            let posted = posts("/decisions/d1/resolve");
            check(
                posted.len() == 1 && posted[0]["body"] == serde_json::json!({"choice": "accepted", "expected_revision": 3}),
                &format!("Deploy accepts the decision at the revision shown: {posted:?}"),
            );
            updates.invoke_cancel_job("j1".into());
            check(window.get_overlay() == "processes" && window.global::<crate::ProcessesBridge>().get_confirm().contains("Index the docs"), &format!("Cancel asks first: {:?}", window.global::<crate::ProcessesBridge>().get_confirm()));
            check(requests("DELETE", "/background-jobs/j1").is_empty(), "nothing is cancelled before the answer");
            headless::press(Key::Return);
            check(updates.get_jobs().row_data(0).is_some_and(|j| j.pending), "the job's cancel is in flight");
            true
        })),
        ("cancelled", Box::new(move |_, window, _| {
            if requests("DELETE", "/background-jobs/j1").len() != 1 || window.global::<crate::UpdatesBridge>().get_jobs().row_data(0).is_some_and(|j| j.pending) {
                return false;
            }
            check(true, "the cancel reaches the Host");
            headless::press(Key::Escape);
            true
        })),
        ("cancel closed", Box::new(move |_, window, _| {
            if !window.get_overlay().is_empty() {
                return false;
            }
            check(window.get_updates_focused(), "Escape closes the panel; the Updates have the keyboard back");
            gets.set(requests("GET", "/attention").len());
            headless::press(Key::F5);
            true
        })),
        ("refreshed", Box::new(move |app, window, _| {
            if requests("GET", "/attention").len() <= attention_gets.get() || app.engine.borrow().updates_loading() {
                return false;
            }
            check(true, "F5 reloads the updates");
            window.global::<crate::UpdatesBridge>().invoke_open_report("doc1".into(), "rachel".into());
            true
        })),
        ("report", Box::new(move |_, window, elapsed| {
            if window.get_overlay() != "report" || elapsed < Duration::from_millis(300) {
                return false;
            }
            let blocks: Vec<crate::MessageBlock> = window.global::<crate::ReportBridge>().get_blocks().iter().collect();
            check(window.global::<crate::ReportBridge>().get_title() == "Findings" && window.global::<crate::ReportBridge>().get_summary() == "What we found" && !window.global::<crate::ReportBridge>().get_html(), "Read opens the report with its title and summary");
            check(blocks.len() == 2 && blocks[0].kind == "heading" && blocks[1].kind == "prose", &format!("its Markdown body: {:?}", blocks.iter().map(|b| b.kind.clone()).collect::<Vec<_>>()));
            shot(&out3, "updates-03-report");
            headless::press(Key::Escape);
            true
        })),
        ("report closed", Box::new(|_, window, _| {
            if !window.get_overlay().is_empty() {
                return false;
            }
            check(window.get_surface() == "updates" && window.get_updates_focused(), "Escape closes the report, back on the Updates");
            window.global::<crate::UpdatesBridge>().invoke_open_report("html1".into(), "rachel".into());
            let heading = window.global::<crate::ReportBridge>().get_blocks().row_data(0);
            check(window.global::<crate::ReportBridge>().get_html() && heading.is_some_and(|b| b.kind == "heading"), "an HTML report reads as its headings and text");
            if window.global::<crate::ArtifactPanelBridge>().get_open() {
                window.global::<crate::ArtifactPanelBridge>().invoke_close();
                check(window.get_overlay().is_empty(), "closing the side panel closes the report");
            } else {
                click_at(window, 60.0, 400.0);
                check(window.get_overlay().is_empty(), "a click outside closes the report");
            }
            headless::press(Key::Escape);
            true
        })),
        ("chats", Box::new(|_, window, _| {
            if window.get_surface() != "chats" || !report().composer_focused {
                return false;
            }
            check(true, "Escape goes back to the chats, ready to type");
            window.invoke_surface_chosen("updates".into());
            check(window.get_surface() == "updates", "the rail's Updates button opens them again");
            let mike = window.get_chats().iter().find(|r| r.session == "mike").map_or(0, |r| r.queue);
            check(mike == 1, &format!("the explorer numbers the attention queue: Mike, with a pending decision, is next ({mike})"));
            headless::press_with(&[Key::Control], "j");
            true
        })),
        ("next attention", Box::new(move |app, window, elapsed| {
            if app.engine.borrow().selected_session() != "mike" || window.get_surface() != "chats" || elapsed < Duration::from_millis(400) {
                return false;
            }
            let focus = split_focus::keyboard_region(window);
            let ready = report().composer_focused && focus == Some(format!("composer-box:{}", app.active_id()));
            if !ready && elapsed < Duration::from_secs(2) {
                return false;
            }
            check(ready, &format!("Ctrl+J places the keyboard in Mike's composer, got {focus:?}"));
            shot(&out4, "updates-04-next-attention");
            headless::type_text("inspect draft");
            true
        })),
        ("attention draft", Box::new(move |app, window, elapsed| {
            if elapsed < Duration::from_millis(250) {
                return false;
            }
            shot(&after_typing, "updates-05-attention-draft");
            check(app.engine.borrow().selected_session() == "mike" && app.active_draft() == "inspect draft",
                &format!("Mike's composer received the exact draft, got {:?}", app.active_draft()));
            window.invoke_surface_chosen("updates".into());
            true
        })),
        ("hover an Updates decision without snooze support", Box::new(|_, _, elapsed| {
            let Some(item) = native_ui_checks::element("updates-decision:d2") else { return false };
            if elapsed < Duration::from_millis(500) {
                return false;
            }
            let (x, y, width, height) = rect(&item);
            headless::pointer_move(x + width / 2., y + height / 2.);
            true
        })),
        ("discard from Updates", Box::new(|_, window, _| {
            let Some(button) = decision_action(window, "Discard") else { return false };
            check(button.computed_opacity() > 0. && decision_action(window, "Snooze 24h").is_none(),
                "Discard remains available when the Host lacks reminders");
            let (x, y, width, height) = rect(&button);
            click_at(window, x + width / 2., y + height / 2.);
            true
        })),
        ("Updates dismissal confirmed", Box::new(|_, window, _| {
            let sent = posts("/decisions/d2/dismiss");
            if sent.is_empty() || window.get_attention() != 0 {
                return false;
            }
            check(sent.len() == 1 && sent[0]["body"] == serde_json::json!({"expected_revision": 1})
                && posts("/decisions/d2/resolve").is_empty(), "Discard dismisses only the displayed decision");
            true
        })),
    ];
    run_stages(stages);
}

/// The chat remains mounted behind Updates. Only inspect actions on the
/// current surface, even when the same approval is on both.
fn decision_action(window: &crate::AppWindow, label: &'static str) -> Option<i_slint_backend_testing::ElementHandle> {
    let surface = if window.get_surface() == "updates" { "Updates" } else { "TranscriptRow" };
    i_slint_backend_testing::ElementQuery::from_root(window)
        .match_inherits(surface)
        .match_descendants()
        .match_predicate(move |e| e.size().width > 0. && e.accessible_label().as_deref() == Some(label))
        .find_first()
}

fn ferry(window: &crate::AppWindow) -> Option<crate::ArtifactItem> {
    rows(window).iter().find_map(|row| row.artifacts.iter().find(|card| card.id == "ferry"))
}

fn reminder_card(window: &crate::AppWindow) -> Option<Rect> {
    let id = if window.get_surface() == "updates" { "updates-decision:d1" } else { "decision-card:ferry" };
    native_ui_checks::element(id).map(|e| rect(&e))
}

fn hover_decision(out: &str, name: &'static str) -> Stage {
    let out = out.to_owned();
    ("hover the pending decision", Box::new(move |_, window, elapsed| {
        let Some(card) = reminder_card(window) else { return false };
        if elapsed < Duration::from_millis(800) {
            return false;
        }
        for label in ["Snooze 24h", "Snooze 1 week", "Discard"] {
            check(decision_action(window, label).is_none_or(|b| b.computed_opacity() == 0.),
                &format!("{label} stays hidden at rest"));
        }
        if window.get_surface() == "chats" {
            let Some(first) = native_ui_checks::element("decision-choice:ferry:0") else { return false };
            let Some(second) = native_ui_checks::element("decision-choice:ferry:1") else { return false };
            let (a, b) = (rect(&first), rect(&second));
            check(within(&a, &card) && within(&b, &card) && a.0 + a.2 < b.0
                && a.3 >= 35. && (a.3 - b.3).abs() < 1. && (a.1 - b.1).abs() < 1.,
                &format!("two aligned, padded answer buttons: {a:?}, {b:?}"));
            let approval = native_ui_checks::element("decision-card:ferry").expect("visible approval");
            let hint = approval.query_descendants()
                .match_predicate(|e| e.accessible_id().as_deref() == Some("key-hint"))
                .find_first();
            check(decision_action(window, "Send").is_none() && hint.is_none(),
                "the approval contains only its real choices");
        }
        shot(&out, name);
        headless::pointer_move(card.0 + card.2 / 2., card.1 + card.3 / 2.);
        true
    }))
}

fn pick_reminder(out: &str, name: &'static str, label: &'static str) -> Stage {
    let out = out.to_owned();
    ("cross the gap and choose a reminder", Box::new(move |_, window, elapsed| {
        if elapsed < Duration::from_millis(300) {
            return false;
        }
        let Some(card) = reminder_card(window) else { return false };
        let Some(day) = decision_action(window, "Snooze 24h") else { return false };
        let Some(week) = decision_action(window, "Snooze 1 week") else { return false };
        let Some(discard) = decision_action(window, "Discard") else { return false };
        let (d, w, trash) = (rect(&day), rect(&week), rect(&discard));
        check(discard.computed_opacity() > 0. && (trash.0 - w.0).abs() < 1. && w.1 + w.3 < trash.1
            && trash.1 + trash.3 <= card.1 + card.3, "Discard sits below the reminders in the side menu");
        check(day.computed_opacity() > 0. && week.computed_opacity() > 0.,
            "hover reveals both reminder actions");
        check(d.0 > card.0 + card.2 && (d.0 - w.0).abs() < 1. && d.1 + d.3 < w.1
            && d.1 >= card.1 && w.1 + w.3 <= card.1 + card.3 && d.2 >= 23. && d.3 >= 23.,
            &format!("the two targets stack beside the decision: {card:?}, {d:?}, {w:?}"));
        shot(&out, name);
        headless::pointer_move(card.0 + card.2 - 1., d.1 + d.3 / 2.);
        headless::pointer_move(card.0 + card.2 + 1., d.1 + d.3 / 2.);
        check(day.computed_opacity() > 0., "the hover bridge reaches the side menu");
        headless::pointer_move(w.0 + w.2 / 2., (d.1 + d.3 + w.1) / 2.);
        check(week.computed_opacity() > 0., "the menu stays open between buttons");
        let target = if label == "Snooze 24h" { d } else { w };
        click_at(window, target.0 + target.2 / 2., target.1 + target.3 / 2.);
        true
    }))
}

/// Drive both surfaces against one approval, with the Host checking each revision.
pub(super) fn decision_snooze_check(out: String) {
    let snoozed_out = out.clone();
    run_stages(vec![
        ("decision in chat", Box::new(|_, window, _| {
            let Some(card) = ferry(window) else { return false };
            if !card.can_snooze || window.get_attention() != 1 {
                return false;
            }
            check(!card.question.is_empty() && !card.context.is_empty()
                && card.summary.is_empty() && card.meta.is_empty() && !card.keep_line,
                "the card keeps the full question and context without duplicate lines");
            check(native_ui_checks::drawn_in("ferry", &card.question) == 1 && native_ui_checks::drawn_in("ferry", &card.title) == 0,
                "the question is the card's only heading");
            headless::pointer_exit();
            true
        })),
        hover_decision(&out, "decision-chat"),
        pick_reminder(&out, "decision-chat-hover", "Snooze 1 week"),
        ("wake the inline decision", Box::new(|_, window, _| {
            let Some(card) = ferry(window) else { return false };
            if !card.snoozed || card.decision_busy || card.decision_revision != 2 || window.get_attention() != 0 {
                return false;
            }
            let Some(wake) = decision_action(window, "Unsnooze") else { return false };
            check(wake.computed_opacity() > 0. && decision_action(window, "Snooze 24h").is_none(),
                "a snoozed chat card exposes Unsnooze even after pointer exit");
            wake.invoke_accessible_default_action();
            true
        })),
        ("open Updates", Box::new(|_, window, _| {
            if window.get_attention() != 1 || ferry(window).is_none_or(|card|
                card.snoozed || card.decision_busy || card.decision_revision != 3) {
                return false;
            }
            window.invoke_surface_chosen("updates".into());
            true
        })),
        hover_decision(&out, "decision-updates"),
        pick_reminder(&out, "decision-updates-hover", "Snooze 24h"),
        ("pending decision moves to Snoozed", Box::new(|app, window, _| {
            let bridge = window.global::<crate::UpdatesBridge>();
            if window.get_attention() != 0 || bridge.get_snoozed().row_count() != 1 {
                return false;
            }
            let Some(card) = bridge.get_snoozed().row_data(0) else { return false };
            if card.pending || card.revision != 4 {
                return false;
            }
            check(bridge.get_attention().row_count() == 0, "the confirmed snooze clears the active list and badge");
            app.engine.borrow_mut().set_reading_theme("studio-light");
            crate::pump();
            true
        })),
        ("restore early", Box::new(move |_, window, elapsed| {
            let Some(wake) = decision_action(window, "Unsnooze") else { return false };
            let bridge = window.global::<crate::UpdatesBridge>();
            if elapsed < Duration::from_millis(300) || bridge.get_loading() {
                return false;
            }
            let row = bridge.get_snoozed().row_data(0).expect("one snoozed decision");
            check(!bridge.get_artifacts().iter().any(|artifact| artifact.id == row.artifact_id),
                "the snoozed card appears only in the Snoozed group");
            check(wake.computed_opacity() > 0., "Unsnooze is visible in the Snoozed group");
            shot(&snoozed_out, "decision-snoozed-studio-light");
            let (x, y, width, height) = rect(&wake);
            click_at(window, x + width / 2., y + height / 2.);
            true
        })),
        ("attention restored", Box::new(|_, window, _| {
            let bridge = window.global::<crate::UpdatesBridge>();
            let restored = bridge.get_attention().row_data(0).is_some_and(|card| !card.pending && card.revision == 5);
            if window.get_attention() != 1 || bridge.get_snoozed().row_count() != 0 || !restored {
                return false;
            }
            let bodies: Vec<_> = posts("/decisions/d1/snooze").into_iter().map(|p| p["body"].clone()).collect();
            check(bodies == [
                serde_json::json!({"expected_revision": 1, "duration_secs": 604800}),
                serde_json::json!({"expected_revision": 2, "clear": true}),
                serde_json::json!({"expected_revision": 3, "duration_secs": 86400}),
                serde_json::json!({"expected_revision": 4, "clear": true}),
            ], &format!("each reminder sends one request for the displayed revision: {bodies:?}"));
            window.invoke_surface_chosen("chats".into());
            window.window().set_size(slint::LogicalSize::new(700., 840.));
            true
        })),
        ("hover in a narrow pane", Box::new(|_, window, elapsed| {
            let Some(card) = reminder_card(window) else { return false };
            if elapsed < Duration::from_millis(500) || window.get_surface() != "chats" {
                return false;
            }
            headless::pointer_move(card.0 + card.2 / 2., card.1 + card.3 / 2.);
            true
        })),
        ("check the inside strip", Box::new(|_, window, _| {
            let Some(card) = reminder_card(window) else { return false };
            let Some(day) = decision_action(window, "Snooze 24h") else { return false };
            let Some(week) = decision_action(window, "Snooze 1 week") else { return false };
            let (d, w) = (rect(&day), rect(&week));
            let Some(discard) = decision_action(window, "Discard") else { return false };
            let trash = rect(&discard);
            check(within(&d, &card) && within(&w, &card) && within(&trash, &card)
                && d.0 + d.2 < w.0 && w.0 + w.2 < trash.0 && (d.1 - w.1).abs() < 1.,
                &format!("without a gutter all actions fit inside the corner: {card:?}, {d:?}, {w:?}, {trash:?}"));
            headless::pointer_move(w.0 + w.2 / 2., w.1 + w.3 / 2.);
            true
        })),
        ("check the week tooltip", Box::new(|_, window, elapsed| {
            if elapsed < Duration::from_millis(350) {
                return false;
            }
            chrome_layout_checks::message_tooltip(window, "Snooze 1 week", false);
            headless::pointer_exit();
            check(decision_action(window, "Snooze 1 week").is_none_or(|b| b.computed_opacity() == 0.),
                "leaving the card hides its action strip");
            let Some(card) = reminder_card(window) else { return false };
            headless::pointer_move(card.0 + card.2 / 2., card.1 + card.3 / 2.);
            true
        })),
        ("discard the inline decision", Box::new(|_, window, _| {
            let Some(button) = decision_action(window, "Discard") else { return false };
            let (x, y, width, height) = rect(&button);
            click_at(window, x + width / 2., y + height / 2.);
            true
        })),
        ("inline dismissal confirmed", Box::new(|_, window, _| {
            if ferry(window).is_none_or(|card| card.resolved != "Discarded") {
                return false;
            }
            let sent = posts("/decisions/d1/dismiss");
            check(sent.len() == 1 && sent[0]["body"] == serde_json::json!({"expected_revision": 5})
                && posts("/decisions/d1/resolve").is_empty(), "the side menu dismisses the current revision once");
            check(decision_action(window, "Discard").is_none() && decision_action(window, "Snooze 24h").is_none(),
                "a settled decision has no action strip");
            true
        })),
    ]);
}
