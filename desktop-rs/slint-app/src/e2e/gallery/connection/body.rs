//! Check translated actions where they are drawn, including rows below the fold.
use super::*;
use chrome_layout_checks::{ancestors, descendant, placeholders::border_width};
use i_slint_core::items::Flickable;
use row_overlap_checks::rect as bounds;

const OTHER: &str = "http://127.0.0.1:9";

fn saved(w: &AppWindow) -> Option<usize> {
    w.global::<ConnectionBridge>()
        .get_saved_hosts()
        .iter()
        .position(|host| host.url == OTHER && !host.current)
}

fn reveal(out: &str, scene: &'static str) -> Stage {
    let out = out.to_owned();
    let mut moved = Duration::ZERO;
    (
        scene,
        Box::new(move |_, w, t| {
            if t - moved < Duration::from_millis(400) {
                return false;
            }
            let (content, actions, enabled) = match scene {
                "connection-saved" => {
                    let Some(i) = saved(w) else { return false };
                    (
                        format!("connection-saved-name:{i}"),
                        vec![
                            format!("connection-saved-connect:{i}"),
                            format!("connection-saved-remove:{i}"),
                        ],
                        true,
                    )
                }
                "connection-pair" => (
                    "connection-code".into(),
                    vec!["connection-pair".into()],
                    false,
                ),
                _ => (
                    "connection-organization".into(),
                    vec!["connection-sign-in".into()],
                    false,
                ),
            };
            let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
            let Some(item) = descendant(&tree, &content) else {
                return false;
            };
            let Some(viewport) =
                ancestors(item.clone()).find(|p| p.downcast::<Flickable>().is_some())
            else {
                return false;
            };
            let clip = bounds(&viewport);
            let label = if enabled {
                bounds(&item)
            } else {
                let Some(field) = ancestors(item).find(|p| border_width(p) > 0.) else {
                    return false;
                };
                bounds(&field)
            };
            let Some(last) = descendant(&tree, actions.last().unwrap()) else {
                return false;
            };
            let button = bounds(&last);
            let bottom = (button.1 + button.3).max(label.1 + label.3);
            if label.1 < clip.1 - 1. || bottom > clip.1 + clip.3 + 1. {
                let middle = clip.1 + clip.3 / 2.;
                headless::wheel(
                    clip.0 + clip.2 / 2.,
                    middle,
                    middle - (label.1 + bottom) / 2.,
                );
                moved = t;
                return false;
            }
            let Some(card) = area("connection-card") else {
                return false;
            };
            let fits = |b: &Rect| {
                within(b, &clip) && b.0 >= card.0 + 23.5 && b.0 + b.2 <= card.0 + card.2 - 23.5
            };
            check(
                fits(&label) && label.2 >= 119.5,
                &format!("{content} has space in the body {clip:?} at {label:?}"),
            );
            let mut occupied = vec![label];
            for id in &actions {
                let (Some(control), Some(node)) = (element(id), descendant(&tree, id)) else {
                    return false;
                };
                let b = bounds(&node);
                let caption = control.accessible_label().unwrap_or_default();
                let ok = node.is_visible()
                    && fits(&b)
                    && control.accessible_enabled() == Some(enabled)
                    && !caption.is_empty()
                    && errorbar::label_bounds(&node, &caption).is_some_and(|ink| {
                        ink.0 >= b.0 + 11.5 && ink.0 + ink.2 <= b.0 + b.2 - 11.5
                    })
                    && occupied
                        .iter()
                        .all(|p| p.0 + p.2 + 5.5 <= b.0 || p.1 + p.3 + 5.5 <= b.1);
                check(
                    ok,
                    &format!(
                        "{id} {caption:?} enabled={enabled} fits at {b:?} in {clip:?}, clear of {occupied:?}"
                    ),
                );
                occupied.push(b);
            }
            shot(&out, scene);
            if enabled {
                headless::click(button.0 + button.2 / 2., button.1 + button.3 / 2.);
            }
            true
        }),
    )
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "add a second saved Host in memory",
        Box::new(|app, w, _| {
            w.global::<ConnectionBridge>()
                .set_dialog_state("live".into());
            let mut engine = app.engine.borrow_mut();
            clarp_core::hosts::remember(engine.settings_mut(), OTHER, "Elsewhere");
            crate::app::refresh::sync_saved_hosts(&engine, w);
            true
        }),
    ));
    stages.push(reveal(out, "connection-saved"));
    stages.push((
        "remove only the test Host",
        Box::new(|app, w, _| {
            if saved(w).is_some() {
                return false;
            }
            let hosts = app.engine.borrow().saved_hosts();
            let primary = w.global::<ConnectionBridge>().get_base_url();
            check(
                hosts.iter().any(|h| h.url == primary.as_str())
                    && !hosts.iter().any(|h| h.url == OTHER),
                "pointer removed the extra saved Host and retained the primary",
            );
            true
        }),
    ));
    stages.push(reveal(out, "connection-pair"));
    stages.push(reveal(out, "connection-work"));
}
