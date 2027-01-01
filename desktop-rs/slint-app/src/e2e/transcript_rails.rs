//! Replay a fixed stack of projected rows so live updates cannot change
//! the geometry between measuring the controls and capturing their frame.
use super::{Stage, check, labelled, native_ui_checks::element, rect, run_stages, shot};
use crate::{MessageRow, artifacts_view, live_view};
use clarp_core::live_present::{Entry, Kind};
use serde_json::json;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::time::Duration;

fn sample(app: &crate::App) -> Vec<MessageRow> {
    let engine = app.engine.borrow();
    let state = artifacts_view::CardState {
        cursor: "",
        editing: "",
        choices: &Default::default(),
        drafts: &Default::default(),
        seen_pending: &Default::default(),
        signs: &crate::share_view::Signs::new(app),
        apart: false,
    };
    let overrides = crate::commands::overrides_of(&engine);
    let report = |title: &str, summary: &str| {
        artifacts_view::card_with_overrides(
            &json!({"type":"html_form","read_only":true,"artifact_id":title,"title":title,
            "summary":summary,"status":"ready","content":"<p>Results</p>"}),
            &engine,
            &state,
            &overrides,
        )
    };
    let prose = |author: &str, text: &str| MessageRow {
        id: author.into(),
        author: author.into(),
        blocks: ModelRc::new(VecModel::from(live_view::message_blocks(text))),
        stamp: if app.prefs.borrow().timestamps {
            "10:42".into()
        } else {
            Default::default()
        },
        ..Default::default()
    };
    let mut reply = prose(
        "assistant",
        "Both reports are ready. I’m checking the remaining entries.",
    );
    reply.artifacts = ModelRc::new(VecModel::from(vec![
        artifacts_view::artifact_item(&json!({
            "type": "file", "artifact_id": "totals", "file_name": "Totals.pdf",
            "url": "/files/totals", "size_bytes": 1572864
        })),
        report("Daily review", "All checks passed."),
        report(
            "Weekly review",
            "The full results include the daily totals, the largest changes and a breakdown of the cases that still need review.",
        ),
    ]));
    let fold = |key: &str, title: &str, status: &str| {
        live_view::row(
            &Entry {
                key: key.into(),
                title: title.into(),
                status: status.into(),
                kind: Kind::Fold,
                // The elapsed clock distinguishes this accordion from the sidebar filter.
                meta: if status == "running" {
                    "0:12".into()
                } else {
                    Default::default()
                },
                expandable: status == "completed",
                ..Default::default()
            },
            vec![],
        )
    };
    let mut prompt = MessageRow {
        id: "prompt".into(),
        author: "user".into(),
        ..Default::default()
    };
    prompt.prompt.key = "a2a:prompt".into();
    prompt.prompt.sender = "Ada".into();
    prompt.prompt.initial = "A".into();
    prompt.prompt.line = "Check the latest entries too.".into();
    vec![
        prose("user", "Can you compare the two reports?"),
        reply,
        fold("work", "Working", "running"),
        prompt,
        fold("count", "4 messages between agents", "completed"),
    ]
}

pub(super) fn run(out: String) {
    let mut stages: Vec<Stage> = Vec::new();
    for theme in [
        "cyber-terminal",
        "terminal",
        "studio-dark",
        "studio-light",
        "obsidian-frost-dark",
        "midnight-jazz-noir",
    ] {
        let out = out.clone();
        stages.push((
            "apply theme",
            Box::new(move |app, _, _| {
                if app.engine.borrow().connection_state() != "live" {
                    return false;
                }
                app.engine.borrow_mut().set_reading_theme(theme);
                crate::pump();
                true
            }),
        ));
        stages.push((
            "stack",
            Box::new(|app, _, elapsed| {
                if elapsed < Duration::from_millis(700) {
                    return false;
                }
                let Some(model) = app.active_messages() else {
                    return false;
                };
                model.set_vec(sample(app));
                true
            }),
        ));
        stages.push((
            "rails",
            Box::new(move |app, window, elapsed| {
                if elapsed < Duration::from_millis(400) {
                    return false;
                }
                let Some(dock) = element(&format!("composer-surface:{}", app.active_id())) else {
                    return false;
                };
                let (x, _, w, _) = rect(&dock);
                let look = window.global::<crate::Look>();
                let gap = look.get_message_spacing() * look.get_zoom();
                check(
                    app.engine.borrow().reading_theme() == theme,
                    &format!("selected {theme}"),
                );
                let mut end = None;
                for label in [
                    "File Totals.pdf",
                    "Report Daily review",
                    "Report Weekly review",
                    "Working 0:12",
                    "Ada prompted: Check the latest entries too.",
                    "4 messages between agents",
                ] {
                    let Some(bounds @ (left, top, width, height)) = labelled(label) else {
                        return false;
                    };
                    check(
                        (left - x).abs() < 0.5 && (left + width - x - w).abs() < 0.5,
                        &format!("{theme} {label} {bounds:?} on rails {x}..{}", x + w),
                    );
                    if label == "Report Daily review" {
                        // A single title row and a one-line summary plus padding.
                        let body =
                            window.global::<crate::Palette>().get_body_size() * look.get_zoom();
                        check(
                            height <= 4.2 * body,
                            &format!("{theme} short report height {height} at {body}px"),
                        );
                    }
                    if let Some(bottom) = end {
                        let actual: f32 = top - bottom;
                        check(
                            (actual - gap).abs() <= 1.,
                            &format!("{theme} gap {actual} expected {gap}"),
                        );
                    }
                    end = Some(top + height);
                }
                shot(&out, &format!("rails-{theme}"));
                true
            }),
        ));
    }
    run_stages(stages);
}
