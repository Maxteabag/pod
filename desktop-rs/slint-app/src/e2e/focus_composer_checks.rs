//! `--check focus-composer`: I puts the keyboard in the composer from every
//! place it can be in a chat, and what is typed straight after it lands. The
//! composer is hidden until then (Settings → Auto-hide input bar) and motion
//! is on, so the first letters come before the first frame of it is drawn.

use std::time::Duration;

use i_slint_core::{
    item_tree::{ItemRc, ParentItemTraversalMode},
    items::TextInput,
    window::WindowInner,
};
use slint::{ComponentHandle, platform::Key};

use super::{
    Stage, app_now, check, report,
    row_overlap_checks::{id_of, rect, visit},
    run_stages, shot,
};
use crate::{App, AppWindow, commands, headless};

/// Typed right after I: an I of its own shows that it still types there.
const WORDS: &str = "insight i keep";

struct Case {
    from: &'static str,
    reach: fn(&App, &AppWindow),
    there: fn(&App, &AppWindow) -> bool,
    hidden: bool,
}

fn from(
    from: &'static str,
    reach: fn(&App, &AppWindow),
    there: fn(&App, &AppWindow) -> bool,
) -> Case {
    Case {
        from,
        reach,
        there,
        hidden: true,
    }
}

/// The drawn message text of the open chat that can be selected.
fn message_text(window: &AppWindow) -> Option<ItemRc> {
    let mut found = None;
    let root = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    visit(&root, &mut |item| {
        if found.is_none()
            && item.is_visible()
            && read_only(item)
            && in_chat(item)
            && rect(item).1 > 60.
        {
            found = Some(item.clone());
        }
        found.is_some()
    });
    found
}

fn read_only(item: &ItemRc) -> bool {
    item.downcast::<TextInput>()
        .is_some_and(|input| input.as_pin_ref().read_only())
}

fn in_chat(item: &ItemRc) -> bool {
    let mut at = Some(item.clone());
    while let Some(item) = at {
        if id_of(&item).is_some_and(|id| id.starts_with("chat:")) {
            return true;
        }
        at = item.parent_item(ParentItemTraversalMode::StopAtPopups);
    }
    false
}

fn click_message(_: &App, window: &AppWindow) {
    let Some(text) = message_text(window) else {
        check(false, "the chat shows message text to click");
        return;
    };
    let (x, y, _, height) = rect(&text);
    headless::click(x + 6., y + (height / 2.).min(8.));
}

fn on_message(_: &App, window: &AppWindow) -> bool {
    let item = WindowInner::from_pub(window.window())
        .focus_item
        .borrow()
        .upgrade();
    item.is_some_and(|item| read_only(&item) && in_chat(&item))
}

/// The height of the composer I goes to.
fn composer_height(app: &App) -> f32 {
    let beside = app.engine.borrow().panes().chat_beside_artifact();
    let pane = beside.unwrap_or_else(|| app.active_id().to_string());
    super::workspace_checks::composer_box_height(&pane)
}

fn in_transcript(_: &App, _: &AppWindow) -> bool {
    report().transcript_focused
}

fn cases() -> Vec<Case> {
    vec![
        from("the chat", |app, _| app.focus_transcript(), in_transcript),
        from("clicked message text", click_message, on_message),
        from(
            "the explorer",
            |_, _| headless::press_with(&[Key::Control], "e"),
            |_, window| window.get_sidebar_focused(),
        ),
        from(
            "the chat after another window",
            |app, _| {
                app.focus_transcript();
                headless::set_active(false);
                headless::set_active(true);
            },
            in_transcript,
        ),
        from(
            "the chat after a dialog",
            |_, window| {
                commands::run(&app_now(), window, "help-keys");
                check(
                    !window.get_overlay().is_empty(),
                    "the key help opens over the chat",
                );
                commands::close_overlay(&app_now(), window);
            },
            |_, window| window.get_overlay().is_empty() && report().transcript_focused,
        ),
        // The card went away with the keyboard still in its answer field,
        // so nothing took its word back.
        from(
            "the chat after a card's field is gone",
            |app, window| {
                window.global::<crate::ArtifactBridge>().set_editing(true);
                app.focus_transcript();
            },
            in_transcript,
        ),
        from(
            "an open artifact",
            |_, window| {
                window.global::<crate::ArtifactBridge>().set_editing(false);
                commands::run(&app_now(), window, "chat-artifacts");
            },
            |app, window| {
                app.engine.borrow().panes().active_is_artifact()
                    && window.get_artifact_panel_focused()
            },
        ),
        from(
            "another chat",
            |app, window| {
                window.invoke_chat_chosen("mike".into());
                app.focus_transcript();
            },
            |app, _| app.active_session() == "mike" && report().transcript_focused,
        ),
        Case {
            hidden: false,
            ..from(
                "the chat with the composer always shown",
                |app, window| {
                    crate::look::set_pref(&app_now(), window, "autohidecomposer", "off");
                    app.focus_transcript();
                },
                in_transcript,
            )
        },
        Case {
            hidden: false,
            ..from(
                "message text beside a shown composer",
                click_message,
                on_message,
            )
        },
    ]
}

pub(super) fn run(out: String) {
    let mut stages: Vec<Stage> = vec![
        (
            "rachel open",
            Box::new(|app, window, _| {
                let open = app
                    .engine
                    .borrow()
                    .conversation("rachel")
                    .is_some_and(|c| !c.loading() && !c.rows().is_empty());
                if !open || !report().composer_focused {
                    return false;
                }
                crate::look::set_pref(&app_now(), window, "reducedmotion", "off");
                crate::look::set_pref(&app_now(), window, "autohidecomposer", "on");
                headless::press(Key::Escape);
                true
            }),
        ),
        (
            "motion on",
            Box::new(|_, window, _| {
                if !report().transcript_focused {
                    return false;
                }
                let look = window.global::<crate::Look>();
                check(
                    look.get_auto_hide_composer() && look.get_t_fast() > 0,
                    "the composer hides by itself, with motion",
                );
                true
            }),
        ),
    ];
    for Case {
        from,
        reach,
        there,
        hidden,
    } in cases()
    {
        let out = out.clone();
        stages.push((
            from,
            Box::new(move |app, window, _| {
                reach(app, window);
                true
            }),
        ));
        stages.push(("press I and type", Box::new(move |app, window, elapsed| {
            let height = composer_height(app);
            let settled = there(app, window) && (height <= 1.) == hidden;
            if (!settled || elapsed < Duration::from_millis(400)) && elapsed < Duration::from_secs(4) {
                return false;
            }
            check(settled, &format!(
                "the keyboard is on {from}, the composer {} (state {}, height {height:.1}, {:?})",
                if hidden { "hidden" } else { "shown" }, commands::context(app, window), report()
            ));
            // No frame between them, as with quick fingers or a slow frame.
            headless::press("i");
            headless::type_text(WORDS);
            true
        })));
        stages.push(("typed", Box::new(move |app, window, elapsed| {
            let (draft, height) = (app.active_draft(), composer_height(app));
            let landed = draft == WORDS && report().composer_focused && height > 20.;
            if !landed && elapsed < Duration::from_secs(2) {
                return false;
            }
            check(landed && commands::context(app, window) == "composer", &format!(
                "I from {from} opens the composer and the words land: {draft:?} (focused {}, height {height:.1})", report().composer_focused
            ));
            if from == "clicked message text" {
                shot(&out, "focus-composer-typed");
            }
            headless::press_with(&[Key::Control], "a");
            headless::press(Key::Backspace);
            true
        })));
        stages.push((
            "emptied",
            Box::new(|app, window, elapsed| {
                if !app.active_draft().is_empty() && elapsed < Duration::from_secs(2) {
                    return false;
                }
                // Escape closes an open artifact before it leaves the composer.
                let artifact = crate::artifact_panel::is_open(window);
                headless::press(Key::Escape);
                if artifact {
                    check(
                        !crate::artifact_panel::is_open(window),
                        "Escape closes the artifact first",
                    );
                }
                !artifact
            }),
        ));
        stages.push((
            "escaped",
            Box::new(move |app, _, elapsed| {
                let height = composer_height(app);
                let left = report().transcript_focused && (height <= 1.) == hidden;
                if !left && elapsed < Duration::from_secs(2) {
                    return false;
                }
                check(
                    left,
                    &format!("Escape gives the keyboard back to the chat (height {height:.1})"),
                );
                true
            }),
        ));
    }
    run_stages(stages);
}
