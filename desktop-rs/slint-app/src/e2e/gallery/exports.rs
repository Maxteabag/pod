//! A table exposes local exports. A chat answer also exposes the Host save action.
use super::*;
use crate::{AppWindow, ArtifactPanelBridge};
use native_ui_checks::{click, element};
use std::path::PathBuf;

const ANSWER: &str = "# Route\n\nWest & East meet at 08:30.";
const MORE: &str = "artifact-panel-export";
const SAVE: &str = "artifact-panel-save";

pub(super) fn check_formats(w: &AppWindow, saved: Option<bool>) {
    use i_slint_core::{item_tree::ItemRc, window::WindowInner};
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    check(
        element(SAVE).is_some() == saved.is_some(),
        "Save as artifact is offered only for the inspected answer",
    );
    let save = saved.map(|done| {
        (
            SAVE,
            if done {
                "Saved as artifact"
            } else {
                "Save as artifact"
            },
        )
    });
    let local = [
        ("export-copy", "Copy"),
        ("export-md", "Save .md"),
        ("export-html", "Save .html"),
    ];
    let mut seen: Vec<Rect> = Vec::new();
    for (id, name) in local
        .into_iter()
        .chain(save)
        .chain([("export-audio-overview", "Create Audio Overview")])
    {
        let action = chrome_layout_checks::descendant(&root, id);
        let label = action
            .as_ref()
            .and_then(|a| errorbar::label_bounds(a, name));
        let target = action.as_ref().map(row_overlap_checks::rect);
        check(
            target.zip(label).is_some_and(|(b, l)| {
                l.0 - b.0 >= 7.
                    && b.0 + b.2 - l.0 - l.2 >= 7.
                    && seen.iter().all(|p| {
                        p.0 + p.2 <= b.0 || b.0 + b.2 <= p.0 || p.1 + p.3 <= b.1 || b.1 + b.3 <= p.1
                    })
            }),
            &format!(
                "{name} fits its button with both margins and no overlap: {label:?} {target:?}"
            ),
        );
        seen.extend(target);
    }
}

// File and clipboard writes are permitted only in check.sh's disposable home.
fn scratch() -> PathBuf {
    let log = PathBuf::from(std::env::var_os("CLARP_TEST_HOST_LOG").expect("private Host log"));
    let dir = log.parent().unwrap();
    assert!(
        dir.starts_with("/var/tmp")
            && dir
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("clarp-slint-check.")
    );
    assert_eq!(
        dir.join("clipboard"),
        PathBuf::from(std::env::var_os("CLARP_TEST_CLIPBOARD").unwrap())
    );
    assert!(url_host(&std::env::var("CLARP_BASE_URL").unwrap()).is_some());
    let downloads = dir.join("home/Downloads");
    assert_eq!(clarp_core::dirs::downloads(), downloads);
    assert_eq!(std::fs::canonicalize(&downloads).unwrap(), downloads);
    assert!(std::fs::read_dir(&downloads).unwrap().next().is_none());
    downloads
}

fn inspect(w: &AppWindow, saved: bool) {
    let viewport = element("reader-viewport").map(|e| rect(&e));
    let height = w
        .window()
        .size()
        .to_logical(w.window().scale_factor())
        .height;
    check(
        viewport.is_some_and(|(_, y, width, h)| width < 250. && h > 0. && y + h <= height + 0.51),
        &format!("reader remains visible below More in the narrow split: {viewport:?}"),
    );
    check_formats(w, Some(saved));
    for id in [
        "export-copy",
        "export-md",
        "export-html",
        SAVE,
        "export-audio-overview",
    ] {
        let target = element(id).map(|e| rect(&e));
        check(
            viewport
                .zip(target)
                .is_some_and(|((x, y, width, _), r)| within(&r, &(x, 0., width, y))),
            &format!("More keeps {id} {target:?} above the reader"),
        );
    }
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    let downloads = scratch();
    stages.push((
        "inspect Rachel's reply",
        Box::new(|app, w, _| {
            let pane = app.active_id();
            if crate::select_text::message_text(app, &pane, "r2").as_deref() != Some(ANSWER) {
                return false;
            }
            crate::artifact_panel::open_message(app, w, &pane, "r2");
            true
        }),
    ));
    stages.push((
        "narrow the answer panel",
        Box::new(|_, w, _| {
            let Some(split) = w.get_splits().row_data(0) else {
                return false;
            };
            w.invoke_resize_split(split.id, 0.78);
            true
        }),
    ));
    for id in ["export-copy", "export-md", "export-html", SAVE] {
        stages.push((
            "open the answer's More menu",
            Box::new(|_, w, t| {
                if t < Duration::from_millis(300) {
                    return false;
                }
                let panel = w.global::<ArtifactPanelBridge>();
                assert_eq!(panel.get_title().as_str(), "Rachel");
                assert_eq!(panel.get_export_text().as_str(), ANSWER);
                check(
                    panel.get_can_save_artifact()
                        && !panel.get_saved_artifact()
                        && posts("/artifacts").is_empty(),
                    "only the message save action can create an artifact",
                );
                click(MORE)
            }),
        ));
        let out = out.to_owned();
        stages.push((
            "activate the displayed export",
            Box::new(move |_, w, t| {
                if t < Duration::from_millis(300) {
                    return false;
                }
                if id == "export-copy" {
                    shot(&out, "message-more");
                    inspect(w, false);
                }
                check(click(id), &format!("click {id} in More"));
                true
            }),
        ));
        let dir = downloads.clone();
        stages.push((
            "check the effect of the export",
            Box::new(move |app, w, t| {
                if t < Duration::from_millis(200) {
                    return false;
                }
                let md = std::fs::read_to_string(dir.join("Rachel.md")).ok();
                let html = std::fs::read_to_string(dir.join("Rachel.html")).ok();
                let expected =
                    match id {
                        "export-copy" => {
                            crate::platform::clipboard::text().as_deref() == Some(ANSWER)
                                && md.is_none()
                                && html.is_none()
                        }
                        "export-md" => md.as_deref() == Some(ANSWER) && html.is_none(),
                        "export-html" => html.is_some_and(|body| {
                            body.contains("<title>Rachel</title>")
                                && body.contains(
                                    "<pre># Route\n\nWest &amp; East meet at 08:30.</pre>",
                                )
                        }),
                        SAVE => {
                            if !app.engine.borrow().update_artifacts().iter().any(|a| {
                                a["artifact_id"] == "saved-reply" && a["session"] == "rachel"
                            }) {
                                return false;
                            }
                            let writes = posts("/artifacts");
                            w.global::<ArtifactPanelBridge>().get_saved_artifact()
                                && writes.len() == 1
                                && writes[0]["body"]["payload"]["content"] == ANSWER
                                && writes[0]["body"]["session"] == "rachel"
                        }
                        _ => unreachable!(),
                    };
                check(
                    expected && element(id).is_none() && sends().is_empty(),
                    &format!("{id} produced the expected result and closed More"),
                );
                true
            }),
        ));
    }
    stages.push(("reopen after saving", Box::new(|_, _, _| click(MORE))));
    let out = out.to_owned();
    stages.push((
        "check the saved state",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            shot(&out, "message-saved");
            inspect(w, true);
            check(
                posts("/artifacts").len() == 1 && sends().is_empty(),
                "one artifact and no chat sends",
            );
            true
        }),
    ));
}
