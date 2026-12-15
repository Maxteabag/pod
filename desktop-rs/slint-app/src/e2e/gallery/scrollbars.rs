//! Real hover and wheel endpoints. A scrollbar may be clipped by a
//! rounded ancestor even though its rectangular hit box is on screen.
use super::*;
use crate::{AppWindow, LaunchHub, ProcessesBridge};
use beauty_compiler::geometry::{Box2, desktop::Surface};
use chrome_layout_checks::ancestors;
use i_slint_backend_testing::ElementQuery;
use i_slint_core::{
    item_tree::ItemRc,
    items::{BasicBorderRectangle, BorderRectangle},
    window::{PopupWindowLocation, WindowInner},
};
use serde_json::json;
use slint::platform::Key;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Scene {
    Models,
    Keys,
    Jobs,
    Chat,
}

#[derive(Clone, Copy, Debug)]
struct Rail {
    frame: Surface,
    bar: Surface,
    thumb: Surface,
}

fn matches(item: &ItemRc, name: &str) -> bool {
    (0..item.element_count().unwrap_or_default()).any(|i| {
        item.element_type_names_and_ids(i)
            .is_some_and(|list| list.iter().any(|(ty, id)| id == name || ty == name))
    })
}

fn radius(item: &ItemRc) -> Option<f32> {
    item.downcast::<BasicBorderRectangle>()
        .map(|r| r.as_pin_ref().border_radius())
        .or_else(|| {
            item.downcast::<BorderRectangle>()
                .map(|r| r.as_pin_ref().border_radius())
        })
        .map(|r| r.get())
}

fn find(root: &ItemRc, scene: Scene, bounds: impl Fn(&ItemRc) -> Box2) -> Option<Rail> {
    let mut bars = Vec::new();
    let wanted = if scene == Scene::Chat {
        "TranscriptScrollbar::thumb"
    } else {
        "ListScrollbar::thumb"
    };
    let shape = |item: &ItemRc| Surface {
        bounds: bounds(item),
        radius: radius(item).unwrap_or_default(),
    };
    row_overlap_checks::visit(root, &mut |item| {
        if !item.is_visible() {
            return true;
        }
        if !matches(item, wanted) {
            return false;
        }
        let thumb = shape(item);
        if thumb.bounds.3 < 12. || thumb.bounds.2 <= 0. || thumb.bounds.2 > 32. {
            return false;
        }
        let Some(bar) = ancestors(item.clone()).skip(1).find(|p| {
            let b = bounds(p);
            b.2 > thumb.bounds.2
                && b.2 <= 40.
                && b.3 > thumb.bounds.3
                && (scene == Scene::Chat || radius(p).is_some())
        }) else {
            return false;
        };
        let frame = if scene == Scene::Chat {
            bar.clone()
        } else {
            let Some(frame) = ancestors(bar.clone()).skip(1).find(|p| {
                let b = bounds(p);
                b.2 > 60. && b.3 >= bounds(&bar).3 && radius(p).is_some()
            }) else {
                return false;
            };
            frame
        };
        let expected = match scene {
            Scene::Keys => ancestors(item.clone()).any(|p| matches(&p, "KeymapEditor")),
            Scene::Jobs => ancestors(item.clone()).any(|p| matches(&p, "ProcessPopover")),
            _ => true,
        };
        if expected {
            bars.push(Rail {
                frame: shape(&frame),
                bar: shape(&bar),
                thumb,
            });
        }
        false
    });
    bars.into_iter()
        .max_by(|a, b| a.bar.bounds.3.total_cmp(&b.bar.bounds.3))
}

fn rail(w: &AppWindow, scene: Scene) -> Option<Rail> {
    let inner = WindowInner::from_pub(w.window());
    if scene == Scene::Models {
        return inner.active_popups().iter().find_map(|popup| {
            let PopupWindowLocation::ChildWindow(origin) = &popup.location else {
                return None;
            };
            let tree = ItemRc::new_root(popup.component.clone());
            find(&tree, scene, |item| {
                let g = item.geometry();
                let p = item.map_to_item_tree(g.origin, &popup.component);
                Box2(p.x + origin.x, p.y + origin.y, g.size.width, g.size.height)
            })
        });
    }
    find(&ItemRc::new_root(inner.component()), scene, |item| {
        let (x, y, w, h) = row_overlap_checks::rect(item);
        Box2(x, y, w, h)
    })
}

fn setup(stages: &mut Vec<Stage>, scene: Scene) {
    match scene {
        Scene::Models => {
            stages.push(("nine model choices",Box::new(|app,_,_| {
                let models:Vec<_>=(1..=8).map(|n|json!({"id":format!("test-{n}"),"label":format!("Model {n}")})).collect();
                let catalog=json!({"providers":{"claude":{"label":"Claude","available":true,"sort_index":1,"models":models}}});
                check(control("/__control/catalog",&catalog).is_ok(),"seed eight models plus Default");
                app.engine.borrow_mut().reconnect();
                crate::pump();
                true
            })));
            stages.push((
                "open Advanced",
                Box::new(|app, w, _| {
                    let e = app.engine.borrow();
                    if e.connection_state() != "live" || !e.model_catalog_loaded() {
                        return false;
                    }
                    drop(e);
                    crate::launch_view::open_hub(&app_now(), w);
                    let hub = w.global::<LaunchHub>();
                    hub.invoke_choose_provider(0);
                    hub.invoke_toggle_edit_model();
                    true
                }),
            ));
            stages.push((
                "open Model",
                Box::new(|_, w, t| {
                    let hub = w.global::<LaunchHub>();
                    if t < Duration::from_millis(350) || !hub.get_editing_model() {
                        return false;
                    }
                    let labels = hub.get_model_labels();
                    check(
                        labels.row_count() == 9,
                        &format!(
                            "the dropdown has nine rows: {:?}",
                            labels.iter().collect::<Vec<_>>()
                        ),
                    );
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
                }),
            ));
        }
        Scene::Jobs => {
            stages.push(("process fixture",Box::new(|_,_,_|{
                let now=chrono::Utc::now().timestamp_millis();
                let jobs:Vec<_>=(1..=26).map(|n|json!({"job_id":format!("test-{n}"),"session":"rachel","agent_id":"a1","status":"running","kind":"watch","title":format!("Build step {n}"),"started_at":now-100000+n*1000,"heartbeat_at":now,"updated_at":now,"generation":1})).collect();
                check(control("/__control/jobs",&json!({"jobs":jobs,"event":{"type":"background-job-updated","job":jobs[0]}})).is_ok(),"26 private jobs");
                true
            })));
            stages.push((
                "open processes",
                Box::new(|app, _, _| {
                    if app
                        .engine
                        .borrow()
                        .agent_processes("rachel")
                        .and_then(|p| p["jobs"].as_array().map(Vec::len))
                        != Some(26)
                    {
                        return false;
                    }
                    headless::press_with(&[Key::Control, Key::Shift], "P");
                    true
                }),
            ));
        }
        Scene::Keys => {
            stages.push((
                "open keymap",
                Box::new(|_, _, _| {
                    headless::press_with(&[Key::Control, Key::Alt], ",");
                    true
                }),
            ));
        }
        Scene::Chat => {
            stages.push((
                "new chat to scroll",
                Box::new(|_, w, _| {
                    if let Ok(width) = std::env::var("CLARP_TEST_SCROLL_WIDTH") {
                        crate::look::set_pref(&app_now(), w, "scrollbarwidth", &width);
                        check(
                            width.parse::<f32>().ok()
                                == Some(w.global::<crate::Look>().get_scrollbar_width()),
                            "the requested scrollbar width is live",
                        );
                    }
                    check(
                        control(
                            "/__control/add-agent",
                            &json!({"session":"edges","persona":"Reader"}),
                        )
                        .is_ok(),
                        "add a private chat",
                    );
                    true
                }),
            ));
            stages.push(("populate history",Box::new(|app,_,_|{
                if app.engine.borrow().roster().find("edges").is_none(){return false}
                let turns:Vec<_>=(0..48).map(|n|json!({"id":format!("step-{n}"),"role":"assistant","text":format!("Chapter {n} · A short trip by train.")})).collect();
                check(control("/__control/turns",&json!({"session":"edges","turns":turns})).is_ok(),"load a long transcript");
                app.engine.borrow_mut().select("edges");
                crate::pump();
                true
            })));
        }
    }
}

fn inspect(w: &AppWindow, scene: Scene, r: Rail, first: bool) {
    let scale = w.window().scale_factor();
    let bar = r.bar.bounds;
    let th = r.thumb.bounds;
    let gap = if first {
        th.1 - bar.1
    } else {
        bar.bottom() - th.bottom()
    };
    let margin = bar.right() - th.right();
    let expected = if scene == Scene::Chat { 4. } else { 16. };
    let actual = r.frame.clearance(r.thumb);
    check(
        (gap - expected).abs() * scale <= 1.
            && margin >= 3.9
            && th.2 >= 2.
            && actual > 0.
            && (scene != Scene::Chat || r.bar.scroll_end(r.thumb, first, scale)),
        &format!(
            "{scene:?} top={first} at {scale}x: end gap {gap}, right {margin}, rounded clearance {actual}, {r:?}"
        ),
    );
    if scene != Scene::Chat {
        adjacent_targets(w, scene, r, first);
    } else {
        let width = w.global::<crate::Look>().get_scrollbar_width();
        check(
            (th.2 - 2. * width).abs() * scale <= 0.51,
            &format!("chat thumb {th:?} expands on hover at width {width}"),
        );
    }
    let center = th.0 + th.2 / 2.;
    let y = if first {
        th.1 + th.2 / 2.
    } else {
        th.bottom() - th.2 / 2.
    };
    let image = headless::frame_rgb();
    let at = |x: f32, y: f32| {
        image
            .get_pixel_checked((x * scale) as u32, (y * scale) as u32)
            .map(|p| p.0)
    };
    let tip = at(center, y);
    let beside = at(th.0 - 2., y);
    check(
        tip.zip(beside)
            .is_some_and(|(a, b)| beauty_compiler::color::contrast(a, b) >= 3.),
        &format!("painted thumb tip {tip:?} beside track {beside:?}"),
    );
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str, scene: Scene) {
    setup(stages, scene);
    for first in [true, false] {
        let name = if first { "top" } else { "bottom" };
        let mut settled = None;
        let out = out.to_owned();
        stages.push((
            name,
            Box::new(move |_, w, t| {
                if t < Duration::from_millis(500) {
                    return false;
                }
                if scene == Scene::Chat && rows(w).len() < 48 {
                    return false;
                }
                if scene == Scene::Jobs
                    && w.global::<ProcessesBridge>().get_jobs().row_count() != 26
                {
                    return false;
                }
                let Some(r) = rail(w, scene) else {
                    if t < Duration::from_secs(3) {
                        return false;
                    }
                    check(false, &format!("no visible {scene:?} scrollbar"));
                    shot(&out, name);
                    return true;
                };
                let b = r.bar.bounds;
                let th = r.thumb.bounds;
                let gap = if first {
                    th.1 - b.1
                } else {
                    b.bottom() - th.bottom()
                };
                let end = if scene == Scene::Chat { 5. } else { 17. };
                if gap > end && t < Duration::from_secs(6) {
                    settled = None;
                    headless::wheel(
                        b.0 - 65.,
                        b.1 + b.3 / 2.,
                        if first { 1600. } else { -1600. },
                    );
                    return false;
                }
                let elapsed = t - *settled.get_or_insert_with(|| {
                    headless::pointer_move(b.0 + b.2 / 2., b.1 + b.3 / 2.);
                    t
                });
                if elapsed < Duration::from_millis(450) {
                    return false;
                }
                shot(&out, name);
                inspect(w, scene, r, first);
                true
            }),
        ));
        if first && scene != Scene::Chat {
            rail_gestures(stages, scene);
        }
    }
    confirm_reachability(stages, scene, out);
}
// Check the hit areas at both ends of the viewport:
// a completely visible thumb can still intercept a click on Stop.
fn adjacent_targets(w: &AppWindow, scene: Scene, r: Rail, first: bool) {
    use i_slint_backend_testing::AccessibleRole;
    use i_slint_core::accessibility::AccessibleStringProperty as Property;
    let b = r.bar.bounds;
    let scale = w.window().scale_factor();
    let eps = 0.51 / scale;
    let frame_gap = r.frame.clearance(r.bar);
    check(
        frame_gap >= 1. - eps,
        &format!("the scrollbar stays inside the rounded frame, gap {frame_gap}"),
    );
    let mut rows = Vec::new();
    match scene {
        Scene::Jobs => {
            let name = if first {
                "Stop Build step 1"
            } else {
                "Stop Build step 26"
            };
            rows.extend(labelled(name));
        }
        Scene::Keys => {
            rows.extend(
                ElementQuery::from_root(w)
                    .match_predicate(|e| e.accessible_role() == Some(AccessibleRole::ListItem))
                    .find_all()
                    .iter()
                    .map(rect)
                    .filter(|&(x, y, width, h)| {
                        x >= r.frame.bounds.0
                            && x < b.0
                            && width > b.2
                            && y >= b.1 - eps
                            && y + h <= b.bottom() + eps
                    }),
            );
        }
        Scene::Models => {
            let inner = WindowInner::from_pub(w.window());
            for popup in inner.active_popups().iter() {
                let PopupWindowLocation::ChildWindow(origin) = &popup.location else {
                    continue;
                };
                row_overlap_checks::visit(
                    &ItemRc::new_root(popup.component.clone()),
                    &mut |item| {
                        if item
                            .accessible_string_property(Property::ItemSelected)
                            .is_some()
                        {
                            let g = item.geometry();
                            let p = item.map_to_item_tree(g.origin, &popup.component);
                            let y = p.y + origin.y;
                            if y < b.bottom() - eps && y + g.size.height > b.1 + eps {
                                rows.push((p.x + origin.x, y, g.size.width, g.size.height));
                            }
                        }
                        false
                    },
                );
            }
            check(
                rows.len() == 8,
                &format!(
                    "the nine-option menu shows eight whole choices at either endpoint, found {}",
                    rows.len()
                ),
            );
        }
        Scene::Chat => unreachable!(),
    }
    let smallest = rows
        .iter()
        .map(|&(x, _, width, _)| b.0 - x - width)
        .fold(f32::INFINITY, f32::min);
    check(
        !rows.is_empty()
            && smallest >= 2. - eps
            && rows.iter().all(|&(x, y, width, h)| {
                width > 0.
                    && h > 0.
                    && x >= r.frame.bounds.0
                    && y >= b.1 - eps
                    && y + h <= b.bottom() + eps
            }),
        &format!(
            "{scene:?} has {} visible targets clear of the groove, minimum gap {smallest}: {:?} ... {:?}",
            rows.len(),
            rows.first(),
            rows.last()
        ),
    );
}

// The actual pointer must reach the last choice and the action beside
// the process scrollbar. No confirmation is accepted in this fixture.
fn confirm_reachability(stages: &mut Vec<Stage>, scene: Scene, out: &str) {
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
        }
        Scene::Jobs => {
            stages.push((
                "click near the right of the last job action",
                Box::new(|_, _, _| {
                    let Some((x, y, width, height)) = labelled("Stop Build step 26") else {
                        return false;
                    };
                    headless::click(x + width - 2., y + height / 2.);
                    true
                }),
            ));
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
                    shot(&out, "confirmation");
                    headless::press(Key::Escape);
                    true
                }),
            ));
        }
        Scene::Keys => {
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
                    shot(&out, "keymap-json");
                    true
                }),
            ));
        }
        Scene::Chat => {}
    }
}

// Exercise the list rail directly, then return to the top. The endpoint
// stages still have to scroll the actual list with a regular wheel event.
fn rail_gestures(stages: &mut Vec<Stage>, scene: Scene) {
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
