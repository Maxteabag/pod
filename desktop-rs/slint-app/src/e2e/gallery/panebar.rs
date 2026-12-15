//! A local table draft and the last auxiliary tab in a narrow workspace pane.
use super::*;
use crate::ArtifactPanelBridge;
use native_ui_checks::element;

const SOURCE: &str = "| Line | Time |\n| --- | --- |\n| West | 08:30 |\n| East | 09:00 |";

fn check_confirmation(w: &crate::AppWindow, title: &str) {
    let editor = w.global::<crate::PrefEditor>();
    let open = w.get_overlay() == crate::look::CONFIRM;
    check(
        open && editor.get_confirm_title() == title
            && editor.get_confirm_message().starts_with("rachel")
            && sends().is_empty(),
        &format!(
            "pointer opens {title} with the original recipient and no sends: {:?} {:?}",
            editor.get_confirm_title(),
            editor.get_confirm_message()
        ),
    );
    if open {
        headless::press(slint::platform::Key::Escape);
    }
}

fn bounds(id: &str) -> Option<Rect> {
    element(id).map(|e| rect(&e))
}

// Shape the actual single-line caption, retaining its alignment. The
// label slot may cover the entire button, including its blank margins.
fn caption(
    item: &i_slint_core::item_tree::ItemRc,
    label: &str,
) -> Option<beauty_compiler::geometry::Box2> {
    use i_slint_core::{
        item_rendering::RenderText,
        items::{ComplexText, SimpleText, TextHorizontalAlignment},
    };
    let (words, alignment) = if let Some(t) = item.downcast::<SimpleText>() {
        let t = t.as_pin_ref();
        (t.text(), RenderText::alignment(t).0)
    } else {
        let t = item.downcast::<ComplexText>()?;
        let t = t.as_pin_ref();
        (t.text(), RenderText::alignment(t).0)
    };
    if words != label {
        return None;
    }
    let (x, _, width, _) = row_overlap_checks::rect(item);
    let (needed, _) = options::text_size(item, label)?;
    if needed > width + 1. {
        return None;
    }
    let (top, bottom) = row_overlap_checks::unclipped_lines(item)?;
    let extra = width - needed;
    let left = x + match alignment {
        TextHorizontalAlignment::Center => extra / 2.,
        TextHorizontalAlignment::Right | TextHorizontalAlignment::End => extra,
        _ => 0.,
    };
    Some(beauty_compiler::geometry::Box2(
        left,
        top,
        needed,
        bottom - top,
    ))
}

// A contained button can still be shorter than the font, and an
// intermediate clip can hide a shifted label even if the button fits.
fn check_toolbar_type(w: &crate::AppWindow, more: bool) {
    use chrome_layout_checks::{ancestors, descendant};
    use i_slint_core::{
        item_tree::ItemRc,
        items::{Clip, ClippedImage, Flickable, ImageItem},
        window::WindowInner,
    };
    use row_overlap_checks::rect as area;

    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let scale = w.window().scale_factor();
    let controls: &[&str] = if more {
        &["artifact-panel-zoom-reset"]
    } else {
        &[
            "artifact-tab-source",
            "artifact-panel-edit-toggle",
            "artifact-panel-save-edit",
            "artifact-panel-revert-edit",
            "artifact-panel-version-pill",
        ]
    };
    for &id in controls {
        let Some(item) = descendant(&root, id) else {
            check(false, &format!("missing {id}"));
            continue;
        };
        let label = if more {
            w.global::<ArtifactPanelBridge>().get_zoom_label()
        } else {
            item.accessible_string_property(
                i_slint_core::accessibility::AccessibleStringProperty::Label,
            )
            .unwrap_or_default()
        };
        let rect = |i: &ItemRc| {
            let (x, y, width, height) = area(i);
            beauty_compiler::geometry::Box2(x, y, width, height)
        };
        let button = rect(&item);
        let mut line = None;
        row_overlap_checks::visit(&item, &mut |node| {
            if !node.is_visible() || line.is_some() {
                return true;
            }
            if let Some(ink) = caption(node, label.as_str()) {
                let visible = ancestors(node.clone())
                    .filter(|p| {
                        p.downcast::<Flickable>().is_some()
                            || p.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip())
                    })
                    .all(|p| rect(&p).shows(Some(ink), scale));
                line = Some((ink, visible));
            }
            line.is_some()
        });
        check(
            line.is_some_and(|(ink, visible)| visible && button.shows(Some(ink.pad(3.)), scale)),
            &format!("{id} {label:?} lines {line:?} clear {button:?} and all clips"),
        );
    }
    let Some(revise) = descendant(&root, "canvas-revise-selection") else {
        return check(false, "missing Revise selection");
    };
    let frame = area(&revise);
    let mut star = None;
    row_overlap_checks::visit(&revise, &mut |i| {
        if i.is_visible()
            && (i.downcast::<ImageItem>().is_some() || i.downcast::<ClippedImage>().is_some())
        {
            star = Some(area(i));
        }
        star.is_some()
    });
    check(
        star.is_some_and(|s| {
            s.2 > 0.
                && s.3 > 0.
                && within(&s, &frame)
                && ((s.1 + s.3 / 2.) - (frame.1 + frame.3 / 2.)).abs() * scale <= 1.
        }),
        &format!("sparkle {star:?} centered in {frame:?}"),
    );
}

// Compare solid accent ink with the actual painted edge, so a descender
// drawn over the border cannot pass just because its text box is centered.
fn check_edit_ink(w: &crate::AppWindow) {
    let Some((x, y, width, height)) = bounds("artifact-panel-edit-toggle") else {
        return check(false, "missing editing button");
    };
    let frame = headless::frame_rgb();
    let s = w.window().scale_factor();
    let px = |v: f32| (v * s).round() as u32;
    let color = w.global::<crate::Palette>().get_accent();
    let rgb = [color.red(), color.green(), color.blue()];
    let mut rows = (px(y)..px(y + height)).filter(|&row| {
        (px(x + 6.)..px(x + width - 6.)).any(|col| {
            frame
                .get_pixel_checked(col, row)
                .is_some_and(|p| p.0.into_iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 24))
        })
    });
    let ink = rows.next().zip(rows.next_back());
    let gap = (2. * s).round() as u32;
    check(
        ink.is_some_and(|(a, b)| a >= px(y) + gap && b + gap < px(y + height)),
        &format!(
            "Editing ink {ink:?} leaves both borders clear in {}..{} at {s}",
            px(y),
            px(y + height)
        ),
    );
}

fn check_steering(w: &crate::AppWindow) {
    let size = w.window().size().to_logical(w.window().scale_factor());
    let footer = bounds("reader-source-viewport")
        .map(|(x, y, width, height)| (x, y + height, width, size.height - y - height));
    let mut seen = Vec::<Rect>::new();
    for id in [
        "canvas-revise-selection",
        "canvas-steer-shorter",
        "canvas-steer-clearer",
        "canvas-steer-fix",
        "canvas-steer-input",
        "canvas-steer-send",
    ] {
        let target = bounds(id);
        check(
            target.zip(footer).is_some_and(|(r, area)| {
                r.2 > 0.
                    && r.3 > 0.
                    && within(&r, &area)
                    && seen.iter().all(|p| {
                        p.0 + p.2 <= r.0 || r.0 + r.2 <= p.0 || p.1 + p.3 <= r.1 || r.1 + r.3 <= p.1
                    })
            }),
            &format!("{id} {target:?} fits without overlap below the editor in {footer:?}"),
        );
        seen.extend(target);
    }
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "expand a table and change a cell",
        Box::new(|app, w, _| {
            let source = SOURCE;
            let block = crate::view::message_block(&clarp_engine::blocks::blocks(source)[0], false);
            let head = block.rows.row_data(0).expect("table header");
            let rows: Vec<_> = block.rows.iter().skip(1).collect();
            let body = slint::ModelRc::new(slint::VecModel::from(rows));
            crate::artifact_panel::show_block(app, w, block, head, body);
            let panel = w.global::<ArtifactPanelBridge>();
            panel.invoke_toggle_edit();
            panel.set_edit_text(source.replace("08:30", "08:45").into());
            panel.invoke_edit_changed(panel.get_edit_text());
            true
        }),
    ));
    stages.push((
        "narrow the artifact pane",
        Box::new(|_, w, _| {
            let Some(split) = w.get_splits().row_data(0) else {
                return false;
            };
            w.invoke_resize_split(split.id, 0.70);
            true
        }),
    ));
    let draft = out.to_owned();
    stages.push((
        "inspect dirty toolbar",
        Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            shot(&draft, "panebar-draft");
            check_toolbar_type(w, false);
            check_edit_ink(w);
            let panel = w.global::<ArtifactPanelBridge>();
            let body = bounds("reader-source-viewport");
            check(
                panel.get_editing()
                    && panel.get_dirty()
                    && panel.get_version_count() == 1
                    && body.is_some_and(|r| r.2 < 350. && r.3 > 0.),
                "single-revision draft in a narrow split",
            );
            for id in [
                "artifact-tab-source",
                "artifact-panel-edit-toggle",
                "artifact-panel-save-edit",
                "artifact-panel-revert-edit",
                "artifact-panel-version-pill",
            ] {
                let button = bounds(id);
                check(
                    body.zip(button)
                        .is_some_and(|((x, y, width, _), r)| within(&r, &(x, 0., width, y))),
                    &format!("{id} {button:?} fits above editor {body:?}"),
                );
            }
            check_steering(w);
            w.invoke_resize_split(w.get_splits().row_data(0).expect("split").id, 0.78);
            true
        }),
    ));
    let narrow = out.to_owned();
    stages.push((
        "inspect steering before switching tabs",
        Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            shot(&narrow, "panebar-draft-narrow");
            check_toolbar_type(w, false);
            check_edit_ink(w);
            let viewport = bounds("reader-source-viewport");
            let more = bounds("artifact-panel-export");
            let external = bounds("artifact-panel-open-external");
            check(
                viewport
                    .zip(more.zip(external))
                    .is_some_and(|(pane, (m, x))| {
                        x.0 >= pane.0
                            && x.0 + x.2 <= m.0
                            && m.0 + m.2 <= pane.0 + pane.2
                            && m.1 + m.3 <= pane.1
                    }),
                &format!("Open {external:?} and More {more:?} above {viewport:?}"),
            );
            check_steering(w);
            check(
                native_ui_checks::click("artifact-panel-export"),
                "open More beside a local draft",
            );
            true
        }),
    ));
    let more = out.to_owned();
    stages.push((
        "inspect more actions",
        Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(350) {
                return false;
            }
            use i_slint_core::{item_tree::ItemRc, window::WindowInner};
            shot(&more, "panebar-more");
            check_toolbar_type(w, true);
            check_steering(w);
            let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
            for (id, name) in [
                ("export-copy", "Copy"),
                ("export-md", "Save .md"),
                ("export-html", "Save .html"),
                ("export-audio-overview", "Create Audio Overview"),
            ] {
                let action = chrome_layout_checks::descendant(&root, id);
                let label = action
                    .as_ref()
                    .and_then(|a| errorbar::label_bounds(a, name));
                check(
                    action.as_ref().zip(label).is_some_and(|(a, l)| {
                        let b = row_overlap_checks::rect(a);
                        l.0 - b.0 >= 7. && b.0 + b.2 - l.0 - l.2 >= 7.
                    }),
                    &format!("{name} fits its button with both margins: {label:?}"),
                );
            }
            let viewport = bounds("reader-source-viewport");
            for id in [
                "artifact-panel-zoom-out",
                "artifact-panel-zoom-reset",
                "artifact-panel-zoom-in",
                "artifact-panel-tools-toggle",
                "artifact-panel-revise-toggle",
                "export-copy",
                "export-md",
                "export-html",
                "export-audio-overview",
            ] {
                let target = bounds(id);
                check(
                    viewport.zip(target).is_some_and(|((x, y, width, h), r)| {
                        h > 0. && within(&r, &(x, 0., width, y))
                    }),
                    &format!("More keeps {id} {target:?} inside the split above {viewport:?}"),
                );
            }
            check(
                native_ui_checks::click("export-audio-overview"),
                "activate Audio Overview",
            );
            true
        }),
    ));
    stages.push((
        "check audio confirmation",
        Box::new(|_, w, elapsed| {
            if elapsed < Duration::from_millis(250) {
                return false;
            }
            check_confirmation(w, "Request Audio Overview?");
            true
        }),
    ));
    stages.push((
        "draft preserved when More closes",
        Box::new(|_, w, elapsed| {
            if elapsed < Duration::from_millis(350) {
                return false;
            }
            let panel = w.global::<ArtifactPanelBridge>();
            check(
                w.get_overlay().is_empty()
                    && panel.get_editing()
                    && panel.get_dirty()
                    && panel.get_edit_text() == SOURCE.replace("08:30", "08:45").as_str()
                    && ["artifact-panel-save-edit", "artifact-panel-revert-edit"]
                        .iter()
                        .all(|id| bounds(id).is_some_and(|r| r.2 > 0. && r.3 > 0.)),
                "closing More restores Save and Revert with the exact edit",
            );
            panel.set_steer_instruction("Keep West first".into());
            true
        }),
    ));
    stages.push((
        "start revision from the footer",
        Box::new(|_, _, elapsed| {
            if elapsed < Duration::from_millis(200) {
                return false;
            }
            check(
                native_ui_checks::click("canvas-steer-send"),
                "activate the wrapped footer action",
            );
            true
        }),
    ));
    stages.push((
        "check revision confirmation",
        Box::new(|_, w, elapsed| {
            if elapsed < Duration::from_millis(250) {
                return false;
            }
            check_confirmation(w, "Send revision request?");
            true
        }),
    ));
    stages.push((
        "scroll auxiliary strip",
        Box::new(|_, _, elapsed| {
            if elapsed < Duration::from_millis(200) {
                return false;
            }
            check(
                sends().is_empty(),
                "canceling revision and audio sent nothing",
            );
            // Reveal the last tab with the mouse. A clipped element is not
            // reachable through the testing backend's accessibility tree.
            if let Some((x, y, _, h)) = bounds("artifact-panel-fullscreen") {
                headless::wheel(x - 32., y + h / 2., -450.);
            }
            true
        }),
    ));
    stages.push((
        "choose the revealed terminal",
        Box::new(|_, _, elapsed| {
            if elapsed < Duration::from_millis(350) {
                return false;
            }
            check(
                native_ui_checks::click("aux-tab-terminal"),
                "wheel exposes Terminal",
            );
            true
        }),
    ));
    let terminal = out.to_owned();
    stages.push((
        "inspect selected terminal",
        Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            shot(&terminal, "panebar-terminal");
            let open = bounds("aux-open-terminal");
            let strip = bounds("artifact-panel-strip");
            check(
                open.zip(strip)
                    .zip(bounds("block-view-close"))
                    .is_some_and(|((b, s), close)| {
                        b.0 >= s.0
                            && b.1 >= s.1 + s.3
                            && b.0 + b.2 <= close.0 + close.2
                            && b.3 >= 24.
                    }),
                &format!("interactive terminal button {open:?} fits under the strip {strip:?}"),
            );
            let full = bounds("artifact-panel-fullscreen");
            let close = bounds("block-view-close");
            let size = w.window().size().to_logical(w.window().scale_factor());
            let frame = (0., 0., size.width, size.height);
            check(
                w.global::<ArtifactPanelBridge>().get_aux_tab() == "terminal",
                "Terminal is selected",
            );
            for id in [
                "aux-tab-canvas",
                "aux-tab-diffs",
                "aux-tab-jobs",
                "aux-tab-terminal",
            ] {
                let tab = bounds(id);
                check(
                    tab.zip(strip).zip(full).is_some_and(|((t, s), f)| {
                        within(&t, &s) && within(&t, &frame) && t.0 + t.2 + 2. <= f.0
                    }),
                    &format!("{id} {tab:?} revealed before pinned controls {full:?}"),
                );
            }
            check(
                full.zip(close).is_some_and(|(f, c)| {
                    [f, c]
                        .into_iter()
                        .all(|r| within(&r, &frame) && r.2 >= 24. && r.3 >= 24.)
                        && (f.0 + f.2 + 2. <= c.0 || f.1 + f.3 + 2. <= c.1)
                }),
                &format!("separate fullscreen {full:?} and close {close:?} hits"),
            );
            true
        }),
    ));
}
