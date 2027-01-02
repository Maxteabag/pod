//! A table exposes local exports. A chat answer also exposes the Host save action.
use super::*;
use crate::{AppWindow, ArtifactPanelBridge};
use native_ui_checks::{click, element};
use std::{
    fs,
    path::{Path, PathBuf},
};

const ANSWER: &str = "<!-- Field notes -->\n# Route\n\nWest & East meet at 08:30.\n\nKeep <tag> and the original line breaks.";
const MORE: &str = "artifact-panel-export";
const SAVE: &str = "artifact-panel-save";
/// The icon beside the title copies; the menu does not repeat it.
const COPY: &str = "block-view-copy";
const ACTIONS: [&str; 4] = [COPY, "export-md", "export-html", SAVE];

pub(super) fn check_formats(w: &AppWindow, saved: Option<bool>) {
    use i_slint_core::{item_tree::ItemRc, window::WindowInner};
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let shown = |id: &str| chrome_layout_checks::descendant(&root, id).is_some_and(|i| i.is_visible());
    check(
        shown(SAVE) == (saved == Some(false)) && !shown("export-copy"),
        "Save as artifact is offered only for an unsaved answer, and Copy once",
    );
    let save = (saved == Some(false)).then_some((SAVE, "Save as artifact"));
    let local = [
        ("export-md", "Save as Markdown"),
        ("export-html", "Save as web page"),
    ];
    let mut seen: Vec<Rect> = Vec::new();
    for (id, name) in local
        .into_iter()
        .chain(save)
        .chain([("export-audio-overview", "Create audio overview")])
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
    assert_eq!(fs::canonicalize(&downloads).unwrap(), downloads);
    assert!(fs::read_dir(&downloads).unwrap().next().is_none());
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
    let save = (!saved).then_some(SAVE);
    for id in ["export-md", "export-html", "export-audio-overview"].into_iter().chain(save) {
        let target = element(id).map(|e| rect(&e));
        check(
            viewport
                .zip(target)
                .is_some_and(|((x, y, width, _), r)| within(&r, &(x, 0., width, y))),
            &format!("More keeps {id} {target:?} above the reader"),
        );
    }
}

// Check the whole set before and after each click. Opening the menu cannot
// produce a result, and a later action cannot clobber a previous file.
fn outputs(w: &AppWindow, dir: &Path, done: &[&str]) {
    let clipboard = PathBuf::from(std::env::var_os("CLARP_TEST_CLIPBOARD").unwrap());
    let copied = if done.contains(&COPY) {
        fs::read_to_string(clipboard).is_ok_and(|text| text == ANSWER)
    } else {
        matches!(clipboard.try_exists(), Ok(false))
    };
    let mut expected = std::collections::BTreeMap::new();
    if done.contains(&"export-md") {
        expected.insert(dir.join("Rachel.md"), ANSWER.to_owned());
    }
    if done.contains(&"export-html") {
        // Keep the entire expected document independent of the export
        // formatter, including escaping, closing tags and final newline.
        // Normalize checkout line endings only on the reference file.
        let html =
            include_str!("../../../../tests/fixtures/export-answer.html").replace("\r\n", "\n");
        expected.insert(dir.join("Rachel.html"), html);
    }
    let files = fs::read_dir(dir).and_then(|entries| {
        entries
            .map(|entry| {
                let path = entry?.path();
                let bytes = fs::read_to_string(&path)?;
                Ok((path, bytes))
            })
            .collect::<std::io::Result<std::collections::BTreeMap<_, _>>>()
    });
    check(
        copied && files.as_ref().is_ok_and(|actual| actual == &expected),
        &format!("exact clipboard and Downloads after {done:?}"),
    );
    let writes = posts("/artifacts");
    let saved = done.contains(&SAVE);
    check(
        w.global::<ArtifactPanelBridge>().get_saved_artifact() == saved
            && writes.len() == usize::from(saved)
            && writes.iter().all(|row| {
                row["body"]["payload"]["content"] == ANSWER && row["body"]["session"] == "rachel"
            })
            && sends().is_empty(),
        &format!("matching save count and no sends after {done:?}"),
    );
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
    for (index, id) in ACTIONS.into_iter().enumerate() {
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
                    panel.get_can_save_artifact(),
                    "the open answer supports saving",
                );
                // Copying beside the title leaves the menu open.
                element("export-md").is_some() || click(MORE)
            }),
        ));
        let dir = downloads.clone();
        let out = out.to_owned();
        stages.push((
            "activate the displayed export",
            Box::new(move |_, w, t| {
                if t < Duration::from_millis(300) {
                    return false;
                }
                outputs(w, &dir, &ACTIONS[..index]);
                if id == COPY {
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
                if id == SAVE
                    && !app
                        .engine
                        .borrow()
                        .update_artifacts()
                        .iter()
                        .any(|a| a["artifact_id"] == "saved-reply" && a["session"] == "rachel")
                {
                    return false;
                }
                outputs(w, &dir, &ACTIONS[..=index]);
                check(id == COPY || element(id).is_none(), &format!("{id} closed More"));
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
            outputs(w, &downloads, &ACTIONS);
            true
        }),
    ));
    stages.extend(written_on());
}

/// Somebody writes on and saves again before the first save is answered.
fn written_on() -> Vec<Stage> {
    fn write(w: &AppWindow, text: &str) {
        let panel = w.global::<ArtifactPanelBridge>();
        if !panel.get_editing() {
            panel.invoke_toggle_edit();
        }
        check(panel.get_editing(), "the answer can be written in");
        panel.set_edit_text(text.into());
        panel.invoke_edit_changed(panel.get_edit_text());
        check(panel.get_dirty(), "what was written is not saved yet");
    }
    let sent = || -> Vec<String> {
        let posts = posts("/artifacts");
        posts.iter().filter_map(|post| post["body"]["payload"]["content"].as_str()).filter(|text| text.starts_with("Edit")).map(str::to_owned).collect()
    };
    vec![
        ("no agent sends what the person wrote", Box::new(|_, w, _| {
            if element("export-md").is_some() {
                click(MORE);
            }
            write(w, "Edit A");
            let panel = w.global::<ArtifactPanelBridge>();
            for command in ["ui.artifactpanel.save_edit", "ui.artifactpanel.save_as_artifact"] {
                let done = crate::control::commanded(|| crate::control::registry::DesktopCommandRegistry::named(command, serde_json::json!({})));
                check(
                    done.as_ref().is_err_and(|why| why == "only the person at this computer can do that") && panel.get_editing() && panel.get_dirty(),
                    &format!("{command} leaves what the person wrote where it is: {done:?}"),
                );
            }
            true
        })),
        ("two saves of one answer", Box::new(move |_, w, t| {
            // A command that was not refused would have sent it by now.
            if t < Duration::from_millis(300) {
                return false;
            }
            check(sent().is_empty(), &format!("nothing of it left: {:?}", sent()));
            let panel = w.global::<ArtifactPanelBridge>();
            panel.invoke_save_edit();
            write(w, "Edit B");
            panel.invoke_save_edit();
            true
        })),
        ("the first answer speaks for the first words", Box::new(move |app, w, _| {
            let kept = app.engine.borrow().update_artifacts().iter().any(|a| a["artifact_id"] == "saved-first-edit");
            if !kept || sent().len() < 2 {
                return false;
            }
            check(sent() == ["Edit A", "Edit B"], &format!("each goes once, one after the other: {:?}", sent()));
            let panel = w.global::<ArtifactPanelBridge>();
            check(
                panel.get_edit_text() == "Edit B" && panel.get_source_text() == "Edit A" && panel.get_dirty() && !panel.get_saved_artifact(),
                "what was written since is still not saved",
            );
            check(crate::e2e::control("/__control/release-second-save", &serde_json::json!({})).is_ok(), "the second one may be answered now");
            true
        })),
        ("a refused save leaves the words unsaved", Box::new(move |_, w, _| {
            if !w.get_error().starts_with("Could not save artifact") {
                return false;
            }
            let panel = w.global::<ArtifactPanelBridge>();
            check(
                panel.get_edit_text() == "Edit B" && panel.get_dirty() && !panel.get_saved_artifact() && panel.get_can_save_edit(),
                "the person can save it again",
            );
            check(sent().len() == 2, &format!("nobody sends it again by itself: {:?}", sent()));
            true
        })),
    ]
}
