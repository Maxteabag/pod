use super::*;
use crate::e2e::native_ui_checks::{click, drawn_in, element};

// ---- decision

pub(super) fn decision_stages(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let out2 = out.clone();
    let ids = ["dec-deploy", "dec-refused", "dec-discard", "dec-approved", "dec-declined", "dec-expired", "dec-waiting", "dec-missing", "dec-click"];
    let mut stages = load_chat("art-decision", &["decision"]);
    stages.extend::<Vec<Stage>>(vec![
        ("decision cards", Box::new(move |app, window, elapsed| {
            if !placed(window, &ids, elapsed) {
                return false;
            }
            let deploy = card(window, "dec-deploy").expect("deploy");
            check(deploy.label == "Decision" && deploy.pending && deploy.approval, &format!("a pending approval: {:?} pending {} approval {}", deploy.label, deploy.pending, deploy.approval));
            check(drawn_in("dec-click", "Back up every night at 03:00?") == 1 && drawn_in("dec-click", "Turn on the nightly backups") == 0,
                "an approval's question is its only heading");
            check(deploy.question == "Deploy the billing migration tonight?" && deploy.context.starts_with("All checks are green"), &format!("it asks its question with its context: {:?}", deploy.question));
            check(deploy.meta.contains("Blocks the release train") && deploy.meta.contains("Needs a closer look") && deploy.meta.contains("Time sensitive"), &format!("why, how much effort, how urgent: {:?}", deploy.meta));
            let labels: Vec<String> = deploy.options.iter().map(|o| o.label.to_string()).collect();
            check(labels == ["Ship it", "Hold"] && deploy.chosen == -1, &format!("its own Yes and No labels, none chosen: {labels:?} {}", deploy.chosen));
            let discard = card(window, "dec-discard").expect("discard");
            let plain: Vec<String> = discard.options.iter().map(|o| o.label.to_string()).collect();
            check(plain == ["Yes", "No"] && discard.meta.starts_with("Due "), &format!("the default labels and a due date: {plain:?} {:?}", discard.meta));
            for (id, resolved, ok) in [("dec-approved", "Approved", true), ("dec-declined", "Declined", false), ("dec-expired", "Expired", false)] {
                let shown = card(window, id).expect(id);
                check(!shown.pending && shown.resolved == resolved && shown.resolved_ok == ok && shown.options.row_count() == 0, &format!("{id} shows {resolved:?}: {:?}", shown.resolved));
            }
            let waiting = card(window, "dec-waiting").expect("waiting");
            check(waiting.delivery == "Saved. Waiting to deliver to the agent.", &format!("a saved answer not yet delivered says so: {:?}", waiting.delivery));
            let missing = card(window, "dec-missing").expect("missing");
            check(!missing.pending && missing.question.is_empty() && missing.resolved.is_empty(), "a decision without its question shows only its title");
            app.focus_transcript();
            true
        })),
        ("decision keyboard", Box::new(|_, _, _| {
            if !report().transcript_focused {
                return false;
            }
            headless::press(slint::platform::Key::Home);
            true
        })),
        ("decision at the top", Box::new(|_, _, elapsed| {
            if elapsed < Duration::from_millis(400) {
                return false;
            }
            headless::press(slint::platform::Key::Home);
            true
        })),
        ("decision first card", Box::new(move |app, _, elapsed| {
            // Cards report where they are every 150 ms: wait for the first.
            // Home can stop short of the top while the list corrects its
            // estimates (the transcript's): press it again now and then.
            let shown = crate::artifacts_view::on_screen(app);
            if shown.first().map(String::as_str) != Some("dec-deploy") && elapsed < Duration::from_secs(3) {
                if elapsed.as_millis() % 500 < 100 {
                    headless::press(slint::platform::Key::Home);
                }
                return false;
            }
            headless::press("j");
            true
        })),
        ("decision chosen", Box::new(|_, window, elapsed| {
            if selected(window) != "dec-deploy" {
                if elapsed > Duration::from_secs(2) {
                    check(false, &format!("J at the top selects the first decision: {:?}", selected(window)));
                    return true;
                }
                return false;
            }
            headless::press("2");
            let hold = card(window, "dec-deploy").map(|c| c.chosen).unwrap_or(-2);
            headless::press("1");
            let ship = card(window, "dec-deploy").map(|c| c.chosen).unwrap_or(-2);
            check(hold == 1 && ship == 0, &format!("2 chooses Hold, 1 Ship it: {hold} {ship}"));
            check(posts("/decisions/d-deploy/resolve").is_empty(), "choosing sends nothing yet");
            headless::press("1");
            true
        })),
        ("decision sent", Box::new(|_, window, elapsed| {
            let sent = posts("/decisions/d-deploy/resolve");
            let shown = card(window, "dec-deploy").is_some_and(|c| !c.pending && c.resolved == "Approved");
            if (sent.is_empty() || !shown) && elapsed < Duration::from_secs(4) {
                return false;
            }
            let body = sent.last().map(|e| e["body"].clone()).unwrap_or(Value::Null);
            check(body == json!({"choice": "accepted", "expected_revision": 4}), &format!("1 again approves against the revision seen: {body}"));
            check(shown, &format!("the card shows it approved: {:?}", card(window, "dec-deploy").map(|c| c.resolved)));
            // The other ways in: a refused answer, and discarding.
            let bridge = window.global::<ArtifactBridge>();
            bridge.invoke_choose("dec-refused".into(), 1);
            bridge.invoke_send("dec-refused".into());
            bridge.invoke_discard("dec-discard".into());
            true
        })),
        ("decision refused and discarded", Box::new(move |_, window, elapsed| {
            let refused = card(window, "dec-refused").map(|c| c.status_text.to_string()).unwrap_or_default();
            let discarded = card(window, "dec-discard").is_some_and(|c| c.resolved == "Discarded");
            if (!refused.starts_with("Not sent") || !discarded) && elapsed < Duration::from_secs(4) {
                return false;
            }
            let declined = posts("/decisions/d-refused/resolve").last().map(|e| e["body"].clone()).unwrap_or(Value::Null);
            check(declined == json!({"choice": "rejected", "expected_revision": 2}), &format!("the second answer declines: {declined}"));
            check(refused.contains("changed in the meantime") && card(window, "dec-refused").is_some_and(|c| c.pending), &format!("a refused answer says why and stays open: {refused:?}"));
            let dismissed = posts("/decisions/d-discard/dismiss").last().map(|e| e["body"].clone()).unwrap_or(Value::Null);
            check(dismissed == json!({"expected_revision": 4}) && discarded, &format!("discarding dismisses it: {dismissed}"));
            shot(&out, "artifacts-03-decision");
            true
        })),
        ("decision to the latest", Box::new(|_, _, _| {
            app_now().focus_transcript();
            headless::press(slint::platform::Key::End);
            true
        })),
        ("click the approval once", Box::new(|_, _, elapsed| {
            if elapsed < Duration::from_millis(600) {
                return false;
            }
            click("decision-choice:dec-click:0")
        })),
        ("approval sent", Box::new(|_, _, _| {
            let sent = posts("/decisions/d-click/resolve");
            let Some(post) = sent.first() else { return false };
            check(sent.len() == 1 && post["body"] == json!({"choice": "accepted", "expected_revision": 4}),
                "one click on the first approval choice sends one answer");
            app_now().focus_transcript();
            true
        })),
    ]);
    stages.extend(top_shot(&out2, "artifacts-03b-decision-top"));
    stages
}

// ---- question

/// The keyboard is on the card and the card is on screen: until then its
/// digits do nothing.
fn landed(app: &crate::App, window: &crate::AppWindow, id: &str) -> bool {
    selected(window) == id && crate::artifacts_view::selected(app).as_deref() == Some(id)
}

pub(super) fn question_stages(out: &str) -> Vec<Stage> {
    let (out, out2, out3) = (out.to_owned(), out.to_owned(), out.to_owned());
    let (draft_out, settled_out) = (out.clone(), out.clone());
    let ids = ["q-trip", "q-custom", "q-code", "q-picked", "q-written", "q-ranking", "q-escape", "q-click"];
    let tall: Rc<Cell<f32>> = Rc::default();
    let tall2 = tall.clone();
    let mut stages = load_chat("art-question", &["question"]);
    stages.extend::<Vec<Stage>>(vec![
        ("question cards", Box::new(move |app, window, elapsed| {
            if !placed(window, &ids, elapsed) {
                return false;
            }
            let trip = card(window, "q-trip").expect("trip");
            check(trip.label == "Question" && trip.pending && !trip.approval && !trip.allow_custom, &format!("a pending question offers its options and no field: {:?} {} {} {}", trip.label, trip.pending, trip.approval, trip.allow_custom));
            let options: Vec<(String, String, bool)> = trip.options.iter().map(|o| (o.label.to_string(), o.detail.to_string(), o.recommended)).collect();
            check(
                options.len() == 3 && options[0] == ("Bergen".into(), "Fjords and rain; seven hours by train from Oslo.".into(), false) && options[1].2 && !options[2].2,
                &format!("its options with their descriptions, the recommended one tagged unless its label says so: {options:?}"),
            );
            check(trip.meta.contains("About a minute") && trip.context.starts_with("Budget is 40k"), &format!("its effort and context: {:?}", trip.meta));
            let picked = card(window, "q-picked").expect("picked");
            check(!picked.pending && picked.resolved.is_empty() && picked.answer.is_empty() && picked.chosen == 1, &format!("an answered one marks the option and adds no line: {:?} {:?} {}", picked.resolved, picked.answer, picked.chosen));
            let written = card(window, "q-written").expect("written");
            check(written.answer == "Let's call it Fjord instead" && written.resolved.is_empty() && written.chosen == -1, &format!("words sent from another device show as they were written: {:?}", written.answer));
            let ranking = card(window, "q-ranking").expect("ranking");
            check(ranking.options.row_count() == 0 && ranking.meta.contains("Update Pod"), &format!("a kind of question this app cannot answer says so: {:?}", ranking.meta));
            app.focus_transcript();
            true
        })),
        ("question keyboard", Box::new(|_, _, _| {
            if !report().transcript_focused {
                return false;
            }
            headless::press(slint::platform::Key::Home);
            true
        })),
        ("question at the top", Box::new(|_, _, elapsed| {
            if elapsed < Duration::from_millis(400) {
                return false;
            }
            headless::press(slint::platform::Key::Home);
            true
        })),
        ("question first card", Box::new(move |app, _, elapsed| {
            // Cards report where they are every 150 ms: wait for the first.
            // Home can stop short of the top while the list corrects its
            // estimates (the transcript's): press it again now and then.
            let shown = crate::artifacts_view::on_screen(app);
            if shown.first().map(String::as_str) != Some("q-trip") && elapsed < Duration::from_secs(3) {
                if elapsed.as_millis() % 500 < 100 {
                    headless::press(slint::platform::Key::Home);
                }
                return false;
            }
            shot(&out3, "artifacts-04a-question-top");
            headless::press("j");
            true
        })),
        ("question chosen", Box::new(|_, window, elapsed| {
            if selected(window) != "q-trip" {
                if elapsed > Duration::from_secs(2) {
                    check(false, &format!("J at the top selects the first question: {:?}", selected(window)));
                    return true;
                }
                return false;
            }
            headless::press("2");
            let chosen = card(window, "q-trip").map(|c| c.chosen).unwrap_or(-2);
            check(chosen == 1 && posts("/decisions/q-trip/resolve").is_empty(), &format!("2 chooses Tromsø and sends nothing yet: {chosen}"));
            headless::press("2");
            true
        })),
        ("question answered", Box::new(|_, window, elapsed| {
            let sent = posts("/decisions/q-trip/resolve");
            let shown = card(window, "q-trip").is_some_and(|c| !c.pending && c.chosen == 1 && c.resolved.is_empty() && c.answer.is_empty());
            if (sent.is_empty() || !shown) && elapsed < Duration::from_secs(4) {
                return false;
            }
            let body = sent.last().map(|e| e["body"].clone()).unwrap_or(Value::Null);
            check(body == json!({"answer": {"option_id": "tromso"}, "expected_revision": 7}), &format!("2 again sends the chosen option: {body}"));
            check(shown, "the card marks the option");
            headless::press("j");
            true
        })),
        ("choices take no typed answer", Box::new(move |app, window, elapsed| {
            if !landed(app, window, "q-custom") {
                return elapsed > Duration::from_secs(2) && { check(false, &format!("J moves to the next question: {:?}", selected(window))); true };
            }
            // One heading, the question; the card's title is not drawn too.
            check(drawn_in("q-custom", "Which day suits the demo?") == 1 && drawn_in("q-custom", "Pick the demo day") == 0,
                "the question is the card's only heading");
            check(element("decision-custom:q-custom").is_none() && element("decision-send:q-custom").is_none()
                && element("decision-choice:q-custom:1").is_some(), "the card offers its options and no answer of one's own");
            // The number after the last option does nothing.
            headless::press("3");
            check(card(window, "q-custom").is_some_and(|c| c.chosen == -1 && !c.editing) && crate::commands::context(app, window) == "pane",
                "3 opens nothing on a question with two options");
            shot(&settled_out, "artifacts-04d-question-settled");
            // The option just marked says it; no line repeats it under the options.
            check(drawn_in("q-trip", "Tromsø") == 1 && drawn_in("q-trip", "Answered") == 0, "the picked option is named once");
            headless::press("j");
            true
        })),
        ("custom answer", Box::new(move |app, window, elapsed| {
            if !landed(app, window, "q-code") {
                return elapsed > Duration::from_secs(2) && {
                    check(false, &format!("J moves to the next question: {:?} (cursor {:?}, keyboard in {}, field {}) of {:?}", selected(window), app.artifact_cursor.borrow(), crate::commands::context(app, window), window.global::<ArtifactBridge>().get_editing(), crate::artifacts_view::on_screen(app)));
                    true
                };
            }
            check(element("decision-custom:q-code").is_some() && element("decision-send:q-code").is_none(),
                "a request for a typed value starts closed, without an editor or Send button");
            tall.set(height_of(app, "q-code"));
            // Its only number opens the field.
            headless::press("1");
            true
        })),
        ("writing", Box::new(|app, window, elapsed| {
            let editing = card(window, "q-code").is_some_and(|c| c.chosen == 0 && c.editing);
            if !editing || elapsed < Duration::from_millis(300) {
                return elapsed > Duration::from_secs(2) && { check(false, "1 opens the field"); true };
            }
            check(crate::commands::context(app, window) == "composer", &format!("the keyboard types into it (letters are not shortcuts): context {}, field focused {}", crate::commands::context(app, window), window.global::<ArtifactBridge>().get_editing()));
            check(element("decision-custom:q-code").is_none() && element("decision-send:q-code").is_some(),
                "Send is available while the field is open");
            headless::type_text("Friday, after lunch");
            true
        })),
        ("typed", Box::new(move |app, _, elapsed| {
            if elapsed < Duration::from_millis(400) {
                return false;
            }
            let (before, after) = (tall2.get(), height_of(app, "q-code"));
            check(before > 0.0 && (before - after).abs() < 0.5, &format!("opening the field and typing keep the card's height: {before} then {after}"));
            headless::press(slint::platform::Key::Return);
            true
        })),
        ("custom answer sent", Box::new(move |_, window, elapsed| {
            let sent = posts("/decisions/q-code/resolve");
            let shown = card(window, "q-code").is_some_and(|c| c.resolved.is_empty() && c.answer == "Friday, after lunch") && drawn_in("q-code", "Friday, after lunch") == 1;
            if (sent.is_empty() || !shown) && elapsed < Duration::from_secs(4) {
                return false;
            }
            let body = sent.last().map(|e| e["body"].clone()).unwrap_or(Value::Null);
            check(body == json!({"answer": {"text": "Friday, after lunch"}, "expected_revision": 7}), &format!("Enter in it sends the written answer: {body}"));
            check(shown, "and the card shows it once");
            shot(&out, "artifacts-04-question");
            true
        })),
        ("keyboard back", Box::new(|_, window, elapsed| {
            let back = report().transcript_focused && !window.global::<ArtifactBridge>().get_editing() && card(window, "q-code").is_some_and(|c| !c.editing && !c.pending);
            if !back && elapsed < Duration::from_secs(1) {
                return false;
            }
            check(back, "sent, the keyboard is back on the chat and the field is gone");
            headless::press(slint::platform::Key::End);
            true
        })),
        ("escape from the field", Box::new(|_, _, elapsed| {
            if elapsed < Duration::from_millis(700) {
                return false;
            }
            // From the latest card (q-click), K once more is q-escape.
            headless::press("k");
            headless::press("k");
            true
        })),
        ("escape writing", Box::new(|app, window, elapsed| {
            if !landed(app, window, "q-escape") {
                return elapsed > Duration::from_secs(2) && {
                    check(false, &format!("K reaches the question above the latest: {:?} (cursor {:?}) of {:?}", selected(window), app.artifact_cursor.borrow(), crate::artifacts_view::on_screen(app)));
                    true
                };
            }
            headless::press("1");
            true
        })),
        ("escape typed", Box::new(|app, window, elapsed| {
            let editing = window.global::<ArtifactBridge>().get_editing();
            if !editing {
                return elapsed > Duration::from_secs(2) && { check(false, "1 opens its field"); true };
            }
            headless::type_text("Somewhere warm");
            headless::press(slint::platform::Key::Escape);
            let _ = app;
            true
        })),
        ("escaped", Box::new(|app, window, elapsed| {
            if elapsed < Duration::from_millis(400) {
                return false;
            }
            let shown = card(window, "q-escape");
            check(element("decision-custom:q-escape").is_some() && element("decision-send:q-escape").is_none(),
                "Escape returns to the custom choice without Send");
            check(report().transcript_focused && crate::commands::context(app, window) == "pane" && !window.global::<ArtifactBridge>().get_editing(),
                "Escape gives the keyboard back to the chat");
            check(shown.as_ref().is_some_and(|c| !c.editing && c.pending && c.draft == "Somewhere warm") && posts("/decisions/q-escape/resolve").is_empty(),
                &format!("the field stops taking the keyboard, keeps the draft and sends nothing: {:?}", shown.map(|c| (c.editing, c.draft))));
            true
        })),
        ("reopen the saved draft by pointer", Box::new(|_, _, _| {
            click("decision-custom:q-escape")
        })),
        ("send the saved draft by pointer", Box::new(move |_, window, elapsed| {
            if elapsed < Duration::from_millis(350) || !window.global::<ArtifactBridge>().get_editing() {
                return false;
            }
            shot(&draft_out, "artifacts-04c-question-editor");
            click("decision-send:q-escape")
        })),
        ("draft sent once", Box::new(|_, window, _| {
            if card(window, "q-escape").is_none_or(|c| c.pending || c.editing) {
                return false;
            }
            let sent = posts("/decisions/q-escape/resolve");
            check(sent.len() == 1 && sent[0]["body"] == json!({"answer":{"text":"Somewhere warm"},"expected_revision":7}),
                "clicking Send submits exactly the draft kept by Escape");
            true
        })),
        ("question to the latest", Box::new(|_, _, _| {
            app_now().focus_transcript();
            headless::press(slint::platform::Key::End);
            true
        })),
        ("choose one question option", Box::new(|_, _, elapsed| {
            elapsed >= Duration::from_millis(600) && click("decision-choice:q-click:1")
        })),
        ("one option click sends the answer", Box::new(|_, _, _| {
            let sent = posts("/decisions/q-click/resolve");
            let Some(post) = sent.first() else { return false };
            check(sent.len() == 1 && post["body"] == json!({"answer": {"option_id": "tea"}, "expected_revision": 7}),
                "one option click answers without a separate Send");
            true
        })),
        ("clicked question answered", Box::new(move |_, window, elapsed| {
            let done = card(window, "q-click").is_some_and(|c| !c.pending && c.chosen == 1);
            if !done || elapsed < Duration::from_millis(500) {
                return elapsed > Duration::from_secs(4) && { check(false, "the clicked question is answered"); true };
            }
            check(drawn_in("q-click", "Tea") == 1 && element("decision-choice:q-click:1").is_some_and(|e| e.accessible_checked() == Some(true)),
                "the clicked option stays marked and is named once");
            shot(&out2, "artifacts-04b-question-clicked");
            true
        })),
    ]);
    stages
}
