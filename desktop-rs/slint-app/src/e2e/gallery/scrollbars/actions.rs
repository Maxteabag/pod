use super::*;

// The actual pointer must reach the last choice and the action beside
// the process scrollbar. No confirmation is accepted in this fixture.
pub(super) fn confirm_reachability(stages: &mut Vec<Stage>, scene: Scene, out: &str) {
    match scene {
        Scene::Models => {
            stages.push((
                "select the final model",
                Box::new(|_, w, _| {
                    let Some(r) = rail(w, Scene::Models) else {
                        return false;
                    };
                    let b = r.bar.bounds;
                    let f = r.frame.bounds;
                    headless::click(f.0 + f.2 / 2., b.bottom() - 18.);
                    true
                }),
            ));
            stages.push((
                "verify the selection",
                Box::new(|_, w, t| {
                    if t < Duration::from_millis(350) {
                        return false;
                    }
                    let hub = w.global::<LaunchHub>();
                    check(
                        !dropdown_open(w)
                            && hub.get_model_index() == 8
                            && hub.get_model_labels().row_data(8).as_deref() == Some("Model 8"),
                        &format!(
                            "clicking a revealed row selects the matching model, index {}",
                            hub.get_model_index()
                        ),
                    );
                    true
                }),
            ));
            reopened_model(stages);
        }
        Scene::Jobs => {
            let last = std::rc::Rc::new(std::cell::Cell::new(None));
            let before = last.clone();
            stages.push((
                "click near the right of the last job action",
                Box::new(move |_, _, _| {
                    let Some((x, y, width, height)) = labelled("Stop Build step 26") else {
                        return false;
                    };
                    before.set(Some(y));
                    headless::click(x + width - 2., y + height / 2.);
                    true
                }),
            ));
            let restored = out.to_owned();
            let out = out.to_owned();
            stages.push((
                "read the confirmation",
                Box::new(move |_, w, t| {
                    if t < Duration::from_millis(300) {
                        return false;
                    }
                    let text = w.global::<ProcessesBridge>().get_confirm();
                    let visible = native_ui_checks::element("process-confirm")
                        .zip(rail(w, Scene::Jobs))
                        .is_some_and(|(confirm, r)| {
                            let b = r.bar.bounds;
                            let (x, y, width, h) = rect(&confirm);
                            width > 0.
                                && h > 0.
                                && y >= b.1
                                && y + h <= b.bottom() + 0.51
                                && x + width <= b.0
                        });
                    check(visible, "stop confirmation scrolls into view");
                    check(
                        text.contains("Build step 26"),
                        &format!("the scrollbar leaves the stop button clickable: {text}"),
                    );
                    let root=ItemRc::new_root(WindowInner::from_pub(w.window()).component());
                    let message=chrome_layout_checks::descendant(&root,"process-confirm").and_then(|group| {
                        let frame=row_overlap_checks::rect(&group);
                        Some((frame,errorbar::label_bounds(&group,text.as_str())?))
                    });
                    let buttons=labelled("Keep running").zip(labelled("Stop"));
                    check(message.zip(buttons).is_some_and(|((group,label),(keep,stop))|{
                        label.2 >= group.2-25. && label.1+label.3+5. <= keep.1.min(stop.1)
                            && within(&keep,&group) && within(&stop,&group)
                            && (keep.0+keep.2+5.<=stop.0 || keep.1+keep.3+5.<=stop.1)
                    }),&format!("the confirmation uses the full line above both choices: {message:?} {buttons:?}"));
                    lower_corners(w, "process-confirm");
                    shot(&out, "confirmation");
                    headless::press(Key::Escape);
                    true
                }),
            ));
            check_small_rail(stages, last, restored);
        }
        Scene::Keys => {
            key_hit(stages);
            stages.push((
                "open keymap JSON",
                Box::new(|_, _, _| {
                    let Some((x, y, width, height)) = labelled("Profile JSON") else {
                        return false;
                    };
                    headless::click(x + width / 2., y + height / 2.);
                    true
                }),
            ));
            let out = out.to_owned();
            stages.push((
                "read keymap JSON",
                Box::new(move |_, w, t| {
                    if t < Duration::from_millis(350) {
                        return false;
                    }
                    check(
                        w.global::<crate::KeymapBridge>()
                            .get_profile()
                            .contains("\"version\": 2"),
                        "the test profile contains its version",
                    );
                    let field = labelled("Keymap JSON");
                    let height = w
                        .window()
                        .size()
                        .to_logical(w.window().scale_factor())
                        .height;
                    check(
                        field.is_some_and(|(_, y, w, h)| w > 0. && h > 0. && y + h <= height),
                        &format!("opened profile text area {field:?}"),
                    );
                    check_selected_key(w, true);
                    shot(&out, "keymap-json");
                    headless::press(Key::Home);
                    true
                }),
            ));
            for last in [false, true] {
                stages.push((
                    "see selected keyboard row",
                    Box::new(move |_, w, t| {
                        if t < Duration::from_millis(280) {
                            return false;
                        }
                        check_selected_key(w, last);
                        if !last {
                            headless::press(Key::End);
                        }
                        true
                    }),
                ));
            }
        }
        Scene::Chat => {}
    }
}

// Exercise the list rail directly, then return to the top. The endpoint
// stages still have to scroll the actual list with a regular wheel event.
pub(super) fn rail_gestures(stages: &mut Vec<Stage>, scene: Scene) {
    use scrollbar_checks::pointer;
    stages.push((
        "step with arrow",
        Box::new(move |_, w, _| {
            let Some(r) = rail(w, scene) else {
                return false;
            };
            let b = r.bar.bounds;
            headless::click(b.0 + b.2 / 2., b.bottom() - 8.);
            true
        }),
    ));
    stages.push((
        "start thumb drag",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(200) {
                return false;
            }
            let Some(r) = rail(w, scene) else {
                return false;
            };
            let (b, h) = (r.bar.bounds, r.thumb.bounds);
            check(
                h.1 - b.1 > 16.1,
                &format!("arrow advances the list: {h:?} in {b:?}"),
            );
            pointer("press", b.0 + b.2 / 2., h.1 + h.3 / 2.);
            true
        }),
    ));
    stages.push((
        "drag to the lower stop",
        Box::new(move |_, w, _| {
            let Some(r) = rail(w, scene) else {
                return false;
            };
            let b = r.bar.bounds;
            pointer("release", b.0 + b.2 / 2., b.bottom() - 8.);
            true
        }),
    ));
    stages.push((
        "wheel on scrollbar",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(250) {
                return false;
            }
            let Some(r) = rail(w, scene) else {
                return false;
            };
            let b = r.bar.bounds;
            check(
                (b.bottom() - r.thumb.bounds.bottom() - 16.).abs() < 0.55,
                &format!("drag lands at the last row: {r:?}"),
            );
            headless::wheel(b.0 + b.2 / 2., b.1 + b.3 / 2., 9000.);
            true
        }),
    ));
    stages.push((
        "returned to top",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            let Some(r) = rail(w, scene) else {
                return false;
            };
            check(
                (r.thumb.bounds.1 - r.bar.bounds.1 - 16.).abs() < 0.55,
                &format!("wheel over the rail returns to the top: {r:?}"),
            );
            true
        }),
    ));
}
// Every control near the gutter must still receive pointer input.
pub(super) fn cancel_at_top(stages: &mut Vec<Stage>, by_key: bool) {
    stages.push((
        "ask about first job",
        Box::new(|_, _, t| {
            if t < Duration::from_millis(300) {
                return false;
            }
            let Some((x, y, width, height)) = labelled("Stop Build step 1") else {
                check(false, "first job reachable before asking");
                return true;
            };
            headless::click(x + width - 2., y + height / 2.);
            true
        }),
    ));
    stages.push((
        "keep first job",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            let text = w.global::<ProcessesBridge>().get_confirm();
            let keep = labelled("Keep running");
            check(
                text.contains("Stop Build step 1?") && keep.is_some(),
                &format!("first job asks for confirmation with a cancel target: {text} {keep:?}"),
            );
            if !text.is_empty() {
                if by_key {
                    headless::press(Key::Escape);
                } else if let Some((x, y, width, height)) = keep {
                    headless::click(x + width / 2., y + height / 2.);
                }
            }
            true
        }),
    ));
    stages.push((
        "return to first job",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            let p = w.global::<ProcessesBridge>();
            let top = rail(w, Scene::Jobs).is_some_and(|r| {
                (r.thumb.bounds.1 - r.bar.bounds.1 - 16.).abs() < 0.55
                    && labelled("Stop Build step 1").is_some_and(|(_, y, _, h)| {
                        y >= r.bar.bounds.1 && y + h <= r.bar.bounds.bottom()
                    })
            });
            check(
                top && p.get_confirm().is_empty()
                    && p.get_cursor() == 0
                    && p.get_jobs().row_count() == 26
                    && requests("DELETE", "/background-jobs/test-1").is_empty(),
                &format!(
                    "cancel by key={by_key} restores the first job without stopping it: {:?}",
                    rail(w, Scene::Jobs)
                ),
            );
            // Independent setup for the next gesture even if this check failed.
            if !top && let Some(r) = rail(w, Scene::Jobs) {
                let b = r.bar.bounds;
                headless::wheel(b.0 - 65., b.1 + b.3 / 2., 9000.);
            }
            true
        }),
    ));
}

/// Sample the two painted lower corners. At a concentric corner
/// the first filled pixel on the diagonal lies (1 - 1/√2) radii inside.
fn lower_corners(w: &AppWindow, id: &str) {
    use beauty_compiler::geometry::desktop::{corner_tip, stroke_pixel};

    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let row = chrome_layout_checks::descendant(&root, id);
    let Some((row, r)) = row.zip(rail(w, Scene::Jobs)) else {
        return check(false, &format!("missing bottom surface for {id}"));
    };
    let (x, y, width, height) = row_overlap_checks::rect(&row);
    let scale = w.window().scale_factor();
    let inset = r.frame.bounds.bottom() - y - height;
    let expected = (r.frame.arc() - inset).clamp(0., height.min(width) / 2.);
    // Keep the logical check independent of palette contrast and subpixel rounding.
    let radii = if let Some(item) = row.downcast::<BorderRectangle>() {
        let item = item.as_pin_ref();
        [
            item.border_bottom_left_radius().get(),
            item.border_bottom_right_radius().get(),
        ]
    } else {
        [radius(&row).unwrap_or_default(); 2]
    };
    check(
        radii.iter().all(|r| (r - expected).abs() <= 0.01),
        &format!("{id} lower radii {radii:?} match the inset radius {expected}"),
    );
    let diagonal = (1. - std::f32::consts::FRAC_1_SQRT_2) * expected * scale;
    let image = headless::frame_rgb();
    let px = |v: f32| (v * scale).round() as i32;
    let bottom = px(y + height) - 1;
    let palette = w.global::<crate::Palette>();
    let rgb = |c: slint::Color| [c.red(), c.green(), c.blue()];
    let fill = rgb(palette.get_control());
    let paper = rgb(palette.get_raised());
    let sample = |start: i32, sign: i32| {
        let pixel = |d: i32| {
            image
                .get_pixel_checked((start + sign * d) as u32, (bottom - d) as u32)
                .map(|p| p.0)
        };
        let first = (0..=diagonal.ceil() as i32 + 2)
            .find(|&d| pixel(d).is_some_and(|p| stroke_pixel(p, fill, paper, None)));
        (first, pixel(0))
    };
    let samples = [sample(px(x), 1), sample(px(x + width) - 1, -1)];
    check(
        (inset - 8.).abs() * scale <= 0.51
            && samples.iter().all(|(first, tip)| {
                first.is_some_and(|p| (p as f32 - diagonal).abs() <= 1.)
                    && tip.is_some_and(|p| corner_tip(expected * scale, p, fill, paper))
            }),
        &format!(
            "{id} keeps the lower corners inset by {inset}, diagonal {diagonal:.2}px, first fill and tip {samples:?}"
        ),
    );
}

fn check_small_rail(
    stages: &mut Vec<Stage>,
    last: std::rc::Rc<std::cell::Cell<Option<f32>>>,
    out: String,
) {
    stages.push((
        "resize processes",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(250) {
                return false;
            }
            let after = labelled("Stop Build step 26");
            check(
                last.get().zip(after).is_some_and(|(y, row)| (y - row.1).abs() <= 0.51)
                    && w.global::<ProcessesBridge>().get_confirm().is_empty()
                    && requests("DELETE", "/background-jobs/test-26").is_empty(),
                &format!("Escape returns to the last job at {:?}: {after:?}", last.get()),
            );
            lower_corners(w, "process-job:test-26");
            shot(&out, "restored");
            w.window().set_size(slint::LogicalSize::new(1280., 80.));
            true
        }),
    ));
    let small_y = std::rc::Rc::new(std::cell::Cell::new(None));
    let start = small_y.clone();
    stages.push((
        "press thumb in short rail",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            let Some(r) = rail(w, Scene::Jobs) else {
                return false;
            };
            let (b, h) = (r.bar.bounds, r.thumb.bounds);
            check(
                (b.3 - 48.).abs() <= 1.,
                &format!("short process rail {b:?}"),
            );
            start.set(Some(h.1));
            scrollbar_checks::pointer("press", b.0 + b.2 / 2., h.1 + h.3 / 2.);
            true
        }),
    ));
    stages.push((
        "move short thumb toward opposite end",
        Box::new(|_, w, _| {
            let Some(r) = rail(w, Scene::Jobs) else {
                return false;
            };
            let (b, h) = (r.bar.bounds, r.thumb.bounds);
            let end = if h.1 - b.1 >= b.bottom() - h.bottom() {
                b.1
            } else {
                b.bottom()
            };
            scrollbar_checks::pointer("release", b.0 + b.2 / 2., end);
            true
        }),
    ));
    stages.push((
        "thumb still has travel",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(300) {
                return false;
            }
            let small = rail(w, Scene::Jobs);
            let from = small_y.get();
            check(
                small
                    .zip(from)
                    .is_some_and(|(r, y)| (r.thumb.bounds.1 - y).abs() > 1.),
                &format!("drag still moves the thumb on a 48px rail from {from:?}: {small:?}"),
            );
            true
        }),
    ));
}

fn key_hit(stages: &mut Vec<Stage>) {
    stages.push((
        "click the last whole key row",
        Box::new(|_, w, _| {
            let Some(r) = rail(w, Scene::Keys) else {
                return false;
            };
            let b = r.bar.bounds;
            let row = ElementQuery::from_root(w)
                .match_predicate(|e| {
                    e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::ListItem)
                })
                .find_all()
                .iter()
                .map(rect)
                .filter(|&(x, y, width, h)| {
                    x >= r.frame.bounds.0
                        && x < b.0
                        && width > b.2
                        && y >= b.1
                        && y + h <= b.bottom() + 0.51
                })
                .max_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((x, y, width, height)) = row {
                headless::click(x + width - 2., y + height / 2.);
            }
            check(row.is_some(), "visible key target beside the scrollbar");
            true
        }),
    ));
    stages.push((
        "decline key change",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(250) {
                return false;
            }
            let editor = w.global::<crate::KeymapBridge>();
            let status = editor.get_status();
            let rows = editor.get_rows();
            let chosen = rows.row_data(rows.row_count().saturating_sub(1));
            let capturing = status.starts_with("Press a key");
            check(
                chosen.is_some_and(|row| {
                    row.current
                        && status
                            == format!("Press a key for {} in {}", row.label, editor.get_context())
                                .as_str()
                }),
                &format!("key row receives rebind click beside the scrollbar: {status}"),
            );
            if capturing {
                headless::press(Key::Escape);
            }
            true
        }),
    ));
}

pub(super) fn open_model(w: &AppWindow) -> bool {
    let Some(field) = ElementQuery::from_root(w)
        .match_predicate(|e| {
            e.accessible_label().as_deref() == Some("Model")
                && e.accessible_value().is_some_and(|v| !v.is_empty())
        })
        .find_first()
    else {
        return false;
    };
    let (x, y, width, height) = rect(&field);
    headless::click(x + width / 2., y + height / 2.);
    true
}

fn reopened_model(stages: &mut Vec<Stage>) {
    stages.push(("open again", Box::new(|_, w, _| open_model(w))));
    stages.push((
        "selected row stays in sight",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(380) {
                return false;
            }
            let r = rail(w, Scene::Models);
            check(
                w.global::<LaunchHub>().get_model_index() == 8
                    && r.is_some_and(|r| {
                        (r.bar.bounds.bottom() - r.thumb.bounds.bottom() - 16.).abs() < 0.6
                    }),
                &format!("the selected final model is visible on reopen: {r:?}"),
            );
            true
        }),
    ));
}

fn check_selected_key(w: &AppWindow, last: bool) {
    let rows = w.global::<crate::KeymapBridge>().get_rows();
    let index = if last {
        rows.row_count().saturating_sub(1)
    } else {
        0
    };
    let target = rows
        .row_data(index)
        .filter(|row| row.current)
        .and_then(|row| labelled(&format!("{}: {}", row.label, row.keys)));
    let r = rail(w, Scene::Keys);
    check(
        target.zip(r).is_some_and(|((_, y, _, height), r)| {
            let bar = r.bar.bounds;
            y >= bar.1 - 0.51 && y + height <= bar.bottom() + 0.51
        }),
        &format!("selected key row {index} is visible at {target:?} with the JSON editor open"),
    );
}

// The confirmation stays pending when a user scrolls to another job.
// Replacing or repeating the target must bring the question back, and
// canceling should restore the original reading position.
pub(super) fn replace_job(stages: &mut Vec<Stage>) {
    stages.push((
        "read midway through the jobs",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(200) {
                return false;
            }
            let Some(r) = rail(w, Scene::Jobs) else {
                return false;
            };
            let b = r.bar.bounds;
            headless::wheel(b.0 + b.2 / 2., b.1 + b.3 / 2., -160.);
            true
        }),
    ));
    for by_key in [false, true] {
        cancel_replacement(stages, by_key);
    }
}

fn cancel_replacement(stages: &mut Vec<Stage>, by_key: bool) {
    let first = std::rc::Rc::new(std::cell::Cell::new(None));
    let mark = first.clone();
    stages.push((
        "ask about an intermediate row",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(250) {
                return false;
            }
            let Some(r) = rail(w, Scene::Jobs) else {
                return false;
            };
            let b = r.bar.bounds;
            let row = labelled("Stop Build step 7");
            check(
                row.is_some()
                    && r.thumb.bounds.1 > b.1 + 17.
                    && r.thumb.bounds.bottom() < b.bottom() - 17.,
                &format!("start between both stops: {row:?} {r:?}"),
            );
            if let Some((x, y, width, height)) = row {
                mark.set(Some(y));
                headless::click(x + width / 2., y + height / 2.);
            }
            true
        }),
    ));
    for previous in [7, 2] {
        stages.push((
            "return to the other job with a question pending",
            Box::new(move |_, w, t| {
                if t < Duration::from_millis(300) {
                    return false;
                }
                let Some(r) = rail(w, Scene::Jobs) else {
                    return false;
                };
                check_prompt(w, previous, r);
                let b = r.bar.bounds;
                headless::wheel(b.0 + b.2 / 2., b.1 + b.3 / 2., 9000.);
                true
            }),
        ));
        stages.push((
            "ask about the second job",
            Box::new(move |_, w, t| {
                if t < Duration::from_millis(250) {
                    return false;
                }
                let Some(r) = rail(w, Scene::Jobs) else { return false };
                let b = r.bar.bounds;
                let question = native_ui_checks::element("process-confirm").map(|e| rect(&e));
                check(
                    w.global::<ProcessesBridge>().get_confirm().starts_with(&format!("Stop Build step {previous}?"))
                        && question.is_none_or(|q| q.1 >= b.bottom() - 0.51),
                    &format!("job {previous} prompt scrolled out before replacing it: {question:?}"),
                );
                let Some((x, y, width, height)) = labelled("Stop Build step 2") else {
                    return false;
                };
                headless::click(x + width / 2., y + height / 2.);
                true
            }),
        ));
    }
    stages.push((
        "same request shows again",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(300) {
                return false;
            }
            let Some(r) = rail(w, Scene::Jobs) else {
                return false;
            };
            check_prompt(w, 2, r);
            if by_key {
                headless::press(Key::Escape);
            } else if let Some((x, y, width, height)) = labelled("Keep running") {
                headless::click(x + width / 2., y + height / 2.);
            } else {
                check(false, "Keep running is reachable for the replacement");
            }
            true
        }),
    ));
    stages.push((
        "check the original reading position",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(300) {
                return false;
            }
            let row = labelled("Stop Build step 7");
            check(
                first.get().zip(row).is_some_and(|(y, row)| (y - row.1).abs() <= 0.51)
                    && w.global::<ProcessesBridge>().get_confirm().is_empty()
                    && [7, 2].into_iter().all(|n| requests("DELETE", &format!("/background-jobs/test-{n}")).is_empty()),
                &format!("cancel by key={by_key} restores the original position from {:?} to {row:?} without stopping either run", first.get()),
            );
            true
        }),
    ));
}

fn check_prompt(w: &AppWindow, job: i32, rail: Rail) {
    let panel = w.global::<ProcessesBridge>();
    let text = panel.get_confirm();
    let target = native_ui_checks::element("process-confirm").map(|e| rect(&e));
    let b = rail.bar.bounds;
    check(
        text.starts_with(&format!("Stop Build step {job}?"))
            && target.is_some_and(|(x, y, width, h)| {
                y >= b.1 - 0.51 && y + h <= b.bottom() + 0.51 && x + width <= b.0
            }),
        &format!("visible question for job {job} at {target:?}: {text}"),
    );
}
