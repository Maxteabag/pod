//! A folded fleet under routine changes. Observe every rendered Watch
//! frame as well as the data in the model at the end.
use super::{Stage, app_now, check, control, frame, posts, press, run_stages, shot};
use crate::{AppWindow, headless};
use serde_json::json;
use slint::{ComponentHandle, Model};
use std::{cell::RefCell, rc::Rc, time::Duration};

#[derive(Debug, PartialEq)]
struct Visible {
    sessions: Vec<String>,
    labels: [Option<(i32, i32)>; 2],
    watch: i32,
    decisions: i32,
}

fn visible(window: &AppWindow) -> Visible {
    Visible {
        sessions: window
            .get_chats()
            .iter()
            .map(|a| a.session.to_string())
            .collect(),
        labels: ["fleet-issue:agent-2", "fleet-issue:agent-8"]
            .map(|id| frame(id).map(|f| (f.0.round() as i32, f.1.round() as i32))),
        watch: window.get_brief_watch(),
        decisions: window.get_brief_decisions(),
    }
}

#[derive(Default)]
struct WatchFrames {
    reference: Option<Visible>,
    draws: usize,
    activity: Vec<usize>,
    with_portraits: usize,
    fault: Option<String>,
}

impl WatchFrames {
    fn drawn(&mut self) {
        self.draws += 1;
        let Some(window) = crate::window() else {
            self.fault.get_or_insert_with(|| "window missing".into());
            return;
        };
        let now = visible(&window);
        if self.reference.as_ref() != Some(&now) && self.fault.is_none() {
            self.fault = Some(format!(
                "frame {}: {:?} became {now:?}",
                self.draws, self.reference
            ));
        }
        if now.sessions.len() == 2
            && window
                .get_chats()
                .iter()
                .all(|r| r.portrait.size().width > 0)
        {
            self.with_portraits += 1;
        }
        let app = app_now();
        let engine = app.engine.borrow();
        let working = engine.roster().agents().iter().filter(|a| a.busy).count();
        let brief =
            clarp_presenter::fleet_brief::Brief::read(engine.roster(), engine.attention_items());
        let summary = super::element("front-desk-summary")
            .and_then(|e| e.accessible_label())
            .unwrap_or_default();
        if (brief.working != working || summary != brief.line().as_str()) && self.fault.is_none() {
            self.fault = Some(format!(
                "frame {} showed {summary:?} for {working} working agents",
                self.draws
            ));
        }
        if self.activity.last() != Some(&working) {
            self.activity.push(working);
        }
    }
}

/// Observe the desktop notification sink in the isolated check. The demo
/// Host accepts no user input here. No live notifications are sent.
fn popup_ids() -> Vec<String> {
    std::env::var_os("CLARP_TEST_NOTIFY_LOG")
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|note| note.get("message_id")?.as_str().map(str::to_owned))
        .filter(|id| id.starts_with("fleet-alert-"))
        .collect()
}

fn alert(id: &str, session: usize, kind: &str, question: bool) {
    let mut event = json!({
        "type": "user-notification", "event": kind, "alert": true, "unread": true,
        "notification_id": format!("notice-{id}"), "message_id": format!("fleet-alert-{id}"),
        "session": format!("agent-{session}"), "agent_id": format!("g{session}"),
        "persona": format!("Worker {session}"), "preview": "Review the update",
    });
    if question {
        event["decision_id"] = json!("ask");
        event["response_type"] = json!("single_choice");
        event["options"] = json!([{"id":"day","label":"One day"},{"id":"week","label":"One week"}]);
    }
    check(
        control("/__control/event", &event).is_ok(),
        &format!("the fixture delivers {id}"),
    );
}

/// Large roster fixture. Routine output remains readable even when a
/// decision and a stall belong to otherwise folded helpers.
pub fn fleet_check(out: String) {
    let (first, second) = (out.clone(), out.clone());
    let frames = Rc::new(RefCell::new(WatchFrames::default()));
    let watch = frames.clone();
    let mut step = 0;
    let mut observations = 0;
    let stages: Vec<Stage> = vec![
        (
            "load fleet",
            Box::new(|app, _, _| {
                if app.engine.borrow().roster().len() != 1500 {
                    return false;
                }
                check(
                    control("/__control/activity", &json!({"working":50,"jobs":12})).is_ok(),
                    "set 50 working agents",
                );
                let ask = json!({"items": [{
                    "decision_id": "ask", "session": "agent-4", "title": "Choose a duration",
                    "question": "One day or one week?", "status": "pending"
                }]});
                check(
                    control("/__control/attention", &ask).is_ok(),
                    "one decision card",
                );
                check(
                    control(
                        "/__control/agent",
                        &json!({"session":"agent-8","set":{"backend_quota":{"state":"near"}}}),
                    )
                    .is_ok(),
                    "one low quota",
                );
                let stall = json!({"session": "agent-2", "set": {"stalled_since": 10, "stalled_action": "stop"}});
                check(
                    control("/__control/agent", &stall).is_ok(),
                    "one stalled worker",
                );
                true
            }),
        ),
        (
            "live brief",
            Box::new(move |app, window, elapsed| {
                if window.get_brief_decisions() != 1
                    || window.get_brief_watch() != 2
                    || elapsed < Duration::from_millis(600)
                {
                    return false;
                }
                check(
                    app.engine
                        .borrow()
                        .roster()
                        .agents()
                        .iter()
                        .filter(|a| a.busy)
                        .count()
                        == 50,
                    "50 active in 1,500",
                );
                check(
                    press("front-desk-focus") && window.get_brief_quiet(),
                    "enable decision popups only",
                );
                let summary = frame("front-desk-summary").expect("visible summary");
                let left = frame("front-desk-decisions").expect("decision filter");
                let right = frame("front-desk-copy").expect("copy control");
                check(
                    summary.0 >= left.0 - 1.0 && summary.0 + summary.2 <= right.0 + right.2 + 1.0
                        && summary.1 + summary.3 <= left.1 + 1.0,
                    &format!("summary fits above the actions at both text scales: {summary:?}, {left:?}, {right:?}"),
                );
                shot(&first, "fleet-overview");
                check(press("front-desk-watch"), "open operational issues");
                true
            }),
        ),
        (
            "worker identity",
            Box::new(move |_, window, elapsed| {
                // Wait for first paint and both actual sources. A fallback
                // while loading is fine, a fallback after arrival is a flash.
                if window.get_chats().row_count() != 2
                    || window
                        .get_chats()
                        .iter()
                        .any(|row| row.portrait.size().width == 0)
                    || elapsed < Duration::from_millis(400)
                {
                    return false;
                }
                let sessions: Vec<_> = window
                    .get_chats()
                    .iter()
                    .map(|a| a.session.to_string())
                    .collect();
                check(
                    sessions.iter().any(|s| s == "agent-8")
                        && sessions.iter().any(|s| s == "agent-2"),
                    "watch includes the finished helper with low quota",
                );
                super::super::gallery::edges::header(window);
                let watch = frame("front-desk-watch").expect("the active scope");
                let quiet = frame("front-desk-focus").expect("the notification preference");
                check(
                    watch.1 + watch.3 + 3.9 <= quiet.1 || watch.0 + watch.2 + 3.9 <= quiet.0,
                    &format!("separate space for the active filter {watch:?} and notification mode {quiet:?}"),
                );
                let scale = window.window().scale_factor();
                let image = headless::frame_rgb();
                let accent = window.global::<crate::Palette>().get_accent();
                let px = |v: f32| (v * scale).round() as u32;
                let center = px(quiet.1 + quiet.3 / 2.);
                let loud = (px(quiet.0)..px(quiet.0 + quiet.2)).filter(|&x| {
                    image.get_pixel_checked(x, center).is_some_and(|p| p.0 == [accent.red(),accent.green(),accent.blue()])
                }).count();
                check(loud * 2 < px(quiet.2) as usize,
                    "enabled notification preference stays quieter than the current Watch filter");
                shot(&second, "fleet-watch");
                check(press("front-desk-copy"), "copy status without sending");
                true
            }),
        ),
        (
            "copied",
            Box::new(move |_, window, _| {
                let Some(text) = std::env::var_os("CLARP_TEST_CLIPBOARD")
                    .and_then(|p| std::fs::read_to_string(p).ok())
                else {
                    return false;
                };
                check(
                    text.contains("agent-4")
                        && text.contains("agent-8")
                        && text.contains("agent-2"),
                    "brief names decision owner and both workers",
                );
                check(posts("/send").is_empty(), "no prompts to check status");
                // Run the real partial repaint path. Keep a reference to the
                // two visible rows, including only geometry that must hold
                // steady when unrelated workers start and finish.
                let reference = visible(window);
                check(
                    reference.labels.iter().all(Option::is_some),
                    "both issue labels are drawn",
                );
                watch.borrow_mut().reference = Some(reference);
                headless::pace(headless::Pacing {
                    partial: true,
                    hz: 60,
                });
                headless::verify_paint(true, Some(out.clone()));
                let watch = watch.clone();
                headless::after_draw(Some(Box::new(move || {
                    watch.borrow_mut().drawn();
                })));
                headless::full_frame();
                true
            }),
        ),
        (
            "watch during 50 to 10 to 50 working agents",
            Box::new(move |app, window, _| {
                let frames = frames.borrow();
                observations += 1;
                let working = app
                    .engine
                    .borrow()
                    .roster()
                    .agents()
                    .iter()
                    .filter(|a| a.busy)
                    .count();
                // Request a frame even on an idle display. A timer alone
                // cannot prove that the interim state reached the screen.
                window.window().request_redraw();
                let next = match (step, working, frames.activity.last()) {
                    (0, 50, Some(50)) => 10,
                    (1, 10, Some(10)) => 50,
                    (2, 50, Some(50)) if headless::paint().compared >= 5 => {
                        headless::after_draw(None);
                        let paint = headless::paint();
                        headless::verify_paint(false, None);
                        headless::pace(headless::Pacing::default());
                        check(
                            frames.activity == [50, 10, 50],
                            &format!("working counts drawn in order: {:?}", frames.activity),
                        );
                        check(
                            window.get_brief_watch() == 2 && window.get_brief_decisions() == 1,
                            "routine activity did not create decisions or hide an issue",
                        );
                        check(
                            frames.fault.is_none(),
                            &format!(
                                "two Watch rows stayed in place across {observations} samples and {} drawn frames: {:?}",
                                frames.draws, frames.fault
                            ),
                        );
                        check(
                            paint.stale.is_empty(),
                            &format!(
                                "Watch partial repaints match whole frames: {} differences in {} comparisons, first {:?}",
                                paint.stale.len(),
                                paint.compared,
                                paint.stale.first()
                            ),
                        );
                        check(
                            frames.draws > 0 && frames.with_portraits == frames.draws,
                            &format!(
                                "both portraits present on {} of {} drawn frames",
                                frames.with_portraits, frames.draws
                            ),
                        );
                        return true;
                    }
                    _ => return false,
                };
                check(
                    control("/__control/activity", &json!({"working":next,"jobs":12})).is_ok(),
                    "update routine activity",
                );
                step += 1;
                false
            }),
        ),
        (
            "decision focus",
            Box::new(|app, window, _| {
                if app.engine.borrow().notification_settings().is_none() {
                    return false;
                }
                check(
                    window.get_brief_quiet(),
                    "the desktop is still in decisions-only mode",
                );
                alert("helper", 8, "helper_report", false);
                alert("job", 9, "job_done", false);
                alert("reply", 3, "reply", false);
                alert("request", 5, "needs_you", false);
                alert("decision", 4, "needs_you", true);
                alert("decision", 4, "needs_you", true);
                true
            }),
        ),
        (
            "only the decision interrupted",
            Box::new(|app, window, elapsed| {
                let shown = popup_ids();
                let unread = [3, 4, 5, 8, 9].iter().all(|i| {
                    app.engine
                        .borrow()
                        .roster()
                        .find(&format!("agent-{i}"))
                        .is_some_and(|a| a.unread)
                });
                if !unread || shown.is_empty() || elapsed < Duration::from_millis(500) {
                    return false;
                }
                check(
                    shown == ["fleet-alert-decision"],
                    &format!("one decision popup for six deliveries: {shown:?}"),
                );
                check(
                    window.get_brief_decisions() == 1 && window.get_brief_watch() == 2,
                    "five workers stay unread with one decision and two issues",
                );
                check(
                    press("front-desk-focus") && !window.get_brief_quiet(),
                    "return to the existing popup settings",
                );
                alert("normal", 3, "reply", false);
                true
            }),
        ),
        (
            "normal popups resume",
            Box::new(|_, _, elapsed| {
                let shown = popup_ids();
                if shown.len() < 2 || elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    shown == ["fleet-alert-decision", "fleet-alert-normal"],
                    &format!("normal reply restored without replaying routine activity: {shown:?}"),
                );
                check(
                    posts("/notification-settings").is_empty() && posts("/send").is_empty(),
                    "local focus neither changes the Host settings nor sends a prompt",
                );
                true
            }),
        ),
    ];
    run_stages(stages);
}
