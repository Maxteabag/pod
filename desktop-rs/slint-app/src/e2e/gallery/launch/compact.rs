//! Exercise the actual launch sheet when an error competes with the contact list.
use super::*;
use crate::AppWindow;
use i_slint_core::{
    accessibility::AccessibleStringProperty as Property,
    item_tree::ItemRc,
    items::{ComplexText, Flickable, SimpleText, TextInput, TouchArea},
    window::WindowInner,
};
use slint::platform::Key;

fn viewport_of(w: &AppWindow) -> Rect {
    let size = w.window().size().to_logical(w.window().scale_factor());
    (0., 0., size.width, size.height)
}

// A name can survive clipping. Read the item and every enclosing scroll area.
fn region(w: &AppWindow, matches: impl Fn(&ItemRc) -> bool) -> Option<(Rect, Vec<Rect>)> {
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let mut bounds = None;
    row_overlap_checks::visit(&root, &mut |item| {
        if bounds.is_some() {
            return true;
        }
        if matches(item) && item.is_visible() {
            let clips: Vec<_> = chrome_layout_checks::ancestors(item.clone())
                .filter(|p| p.downcast::<Flickable>().is_some())
                .map(|p| row_overlap_checks::rect(&p))
                .collect();
            if !clips.is_empty() {
                bounds = Some((row_overlap_checks::rect(item), clips));
            }
        }
        bounds.is_some()
    });
    bounds
}

// The narrow painted thumb expands on hover. Its full pointer area
// must remain beside the control even before that animation starts.
fn track(w: &AppWindow, clip: Rect) -> Option<Rect> {
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let mut found = None;
    row_overlap_checks::visit(&root, &mut |item| {
        if let Some(touch) = item.downcast::<TouchArea>()
            && touch.as_pin_ref().enabled()
            && item.is_visible()
        {
            let a = row_overlap_checks::rect(item);
            if (a.1 - clip.1).abs() < 1.
                && (a.3 - clip.3).abs() < 1.
                && (a.0 + a.2 - clip.0 - clip.2).abs() < 1.
                && (1.0..=32.).contains(&a.2)
            {
                found = Some(a);
            }
        }
        found.is_some()
    });
    found
}

fn contact_bounds(w: &AppWindow, index: usize) -> Option<(Rect, Vec<Rect>)> {
    let card = w.global::<LaunchHub>().get_rows().row_data(index)?;
    region(w, |item| {
        item.accessible_string_property(Property::Label).as_ref() == Some(&card.name)
    })
}

fn contact(w: &AppWindow, index: usize) {
    let hub = w.global::<LaunchHub>();
    let bounds = contact_bounds(w, index);
    if let Some((row, clips)) = &bounds
        && let Some(bar) = track(w, clips[0])
    {
        check(
            row.0 + row.2 + 1. <= bar.0,
            &format!("contact {row:?} clear of scrollbar {bar:?}"),
        );
    }
    check(
        hub.get_current() == index as i32
            && bounds.as_ref().is_some_and(|(row, clips)| {
                row.3 > 0.
                    && within(row, &viewport_of(w))
                    && clips.iter().all(|clip| within(row, clip))
            }),
        &format!("selected contact {index} clears the scrolling edges {bounds:?}"),
    );
}

fn error_edge(w: &AppWindow, end: bool) {
    let message = w.global::<LaunchHub>().get_error();
    let bounds = region(w, |item| {
        item.downcast::<SimpleText>()
            .is_some_and(|t| t.as_pin_ref().text() == message)
            || item
                .downcast::<ComplexText>()
                .is_some_and(|t| t.as_pin_ref().text() == message)
    });
    let clip = bounds.as_ref().map(|(_, clips)| clips[0]);
    check(
        bounds.as_ref().is_some_and(|(text, clips)| {
            let viewport = clips[0];
            let delta = text.1 - viewport.1 + if end { text.3 - viewport.3 } else { 0. };
            message.ends_with("10 of 10. Choose a writable project folder.")
                && text.3 > viewport.3
                && viewport.3 >= 20.
                && delta.abs() <= 1.
                && within(&viewport, &viewport_of(w))
        }),
        &format!(
            "scrolling the long error reaches its {} {bounds:?}",
            if end { "last line" } else { "first line" }
        ),
    );
    if !end && let Some((x, y, width, height)) = clip {
        headless::wheel(x + width / 2., y + height / 2., -1600.);
    }
}

pub(super) fn focus(w: &AppWindow, label: &str) {
    let inner = WindowInner::from_pub(w.window());
    let focused = inner.focus_item.borrow().upgrade();
    check(
        focused.is_some_and(|item| {
            // The letters are centred by eye inside the field, which moves the
            // text input itself by a pixel or so. Measure the box around it.
            let framed = usize::from(item.downcast::<TextInput>().is_some());
            let field = chrome_layout_checks::ancestors(item.clone())
                .nth(framed)
                .map_or_else(
                    || row_overlap_checks::rect(&item),
                    |i| row_overlap_checks::rect(&i),
                );
            let ancestry = || chrome_layout_checks::ancestors(item.clone());
            within(&field, &viewport_of(w))
                && ancestry().any(|p| {
                    p.accessible_string_property(Property::Label).as_deref() == Some(label)
                })
                && ancestry()
                    .filter(|p| p.downcast::<Flickable>().is_some())
                    .all(|p| within(&field, &row_overlap_checks::rect(&p)))
        }),
        &format!(
            "visible keyboard focus on {label}: {}",
            crate::platform::keyboard::focus_described(w.window())
        ),
    );
}

// A fixed window height alone cannot establish the conflict across font sizes.
// Use the start of the list, so a scrolled row cannot inflate the required span.
fn shallow_search(w: &AppWindow) {
    // i18n: New chat, search field for agents
    let label = clarp_core::tr!("Search agents");
    let search = region(w, |item| {
        item.accessible_string_property(Property::Label).as_deref() == Some(label.as_str())
    });
    let sizes =
        search
            .zip(contact_bounds(w, 3))
            .and_then(|((field, field_clips), (row, clips))| {
                let [list, body, ..] = clips.as_slice() else {
                    return None;
                };
                let gap = list.1 - field.1 - field.3;
                (field_clips.contains(body) && gap >= 0. && row.3 > 0.)
                    .then_some((body.3, field.3, gap, row.3))
            });
    check(
        w.global::<LaunchHub>().get_current() == 3
            && sizes.is_some_and(|(body, field, gap, row)| {
                field > 0. && body >= field && body + 1. < field + gap + row
            }),
        &format!("only Search fits above the selected contact (body, field, gap, row) {sizes:?}"),
    );
    focus(w, &label);
}

// The keyboard order is search, model, effort.
fn to_effort() {
    headless::press(Key::Tab);
    headless::press(Key::Tab);
}

fn to_search() {
    headless::press_with(&[Key::Shift], Key::Backtab);
    headless::press_with(&[Key::Shift], Key::Backtab);
}

fn actions(w: &AppWindow) -> Option<Rect> {
    use i_slint_backend_testing::{AccessibleRole, ElementQuery};

    // The header close icon has the same accessible name as the footer's Cancel.
    let button = |label: &str| {
        let label = label.to_owned();
        let matches = ElementQuery::from_root(w)
            .match_predicate(move |e| {
                e.type_name().as_deref() == Some("TextButton")
                    && e.accessible_role() == Some(AccessibleRole::Button)
                    && e.accessible_label().as_deref() == Some(label.as_str())
                    && e.size().width > 0.
                    && e.size().height > 0.
            })
            .find_all();
        match matches.as_slice() {
            [item] => Some(rect(item)),
            _ => None,
        }
    };
    let label = w.global::<LaunchHub>().get_confirm_label();
    // i18n: New chat, close the dialog without starting a session
    let actions = button(&clarp_core::tr!("Cancel")).zip(button(&label));
    let screen = viewport_of(w);
    check(
        actions.is_some_and(|(cancel, submit)| {
            [cancel, submit]
                .iter()
                .all(|b| within(b, &screen) && b.3 >= 28. && b.1 + b.3 <= screen.3 - 26.)
                && (cancel.1 + cancel.3 / 2. - submit.1 - submit.3 / 2.).abs() <= 1.
                && cancel.0 + cancel.2 + 5. <= submit.0
        }),
        &format!("Cancel and {label} fit side by side above the lower rim {actions:?}"),
    );
    actions.map(|(cancel, _)| cancel)
}

pub(super) fn settled(name: &'static str, act: fn(&AppWindow)) -> Stage {
    (
        name,
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            act(w);
            true
        }),
    )
}

pub(in crate::e2e::gallery) fn stages(stages: &mut Vec<Stage>, out: &str) {
    fixture(stages);
    stages.push(capture(
        out,
        "new-chat",
        |w| w.global::<LaunchHub>().get_instant_open(),
        |w| {
            let panel = native_ui_checks::element("instant-new-chat-canvas").map(|e| rect(&e));
            for id in [
                "instant-harness-pill",
                "instant-directory-pill",
                "instant-more-options",
                "instant-close",
            ] {
                let target = native_ui_checks::element(id).map(|e| rect(&e));
                check(
                    target
                        .zip(panel)
                        .is_some_and(|(b, p)| within(&b, &p) && within(&p, &viewport_of(w))),
                    &format!("{id} {target:?} in {panel:?}"),
                );
            }
            if let Some((x, y, width, height)) = panel {
                headless::wheel(x + width / 2., y + height * 0.75, -1800.);
            }
        },
    ));
    stages.push(settled("hover beside final starter", |w| {
        if let Some((_, clips)) = region(w, |it| {
            row_overlap_checks::id_of(it).as_deref() == Some("instant-starter-4")
        }) {
            let area = clips[0];
            headless::pointer_move(area.0 + area.2 - 7., area.1 + area.3 / 2.);
        }
    }));
    stages.push(capture(
        out,
        "last-starter",
        |_| true,
        |w| {
            let bounds = region(w, |it| {
                row_overlap_checks::id_of(it).as_deref() == Some("instant-starter-4")
            });
            let bar = bounds.as_ref().and_then(|(_, clips)| track(w, clips[0]));
            check(
                bounds.as_ref().is_some_and(|(starter, clips)| {
                    let stage = clips[0];
                    let edge = bar.map_or(stage.0 + stage.2 - 14., |b| b.0);
                    within(starter, &stage)
                        && edge >= starter.0 + starter.2 + 1.
                        && native_ui_checks::element("instant-new-chat-canvas").is_some_and(|p| {
                            let panel = rect(&p);
                            starter.1 + starter.3 + 6. <= panel.1 + panel.3
                        })
                }),
                &format!("last starter {bounds:?} clears the hovered track {bar:?}"),
            );
            check(
                native_ui_checks::click("instant-more-options"),
                "open the full sheet",
            );
        },
    ));
    stages.push((
        "open model settings",
        Box::new(|_, w, t| {
            let hub = w.global::<LaunchHub>();
            if t < Duration::from_millis(250)
                || w.get_overlay() != "new-session"
                || hub.get_rows().row_count() < 4
            {
                return false;
            }
            hub.invoke_choose_provider(1);
            hub.invoke_model_chosen(1);
            true
        }),
    ));
    stages.push(capture(
        out,
        "contacts",
        |w| w.get_overlay() == "new-session",
        |w| {
            contact(w, 0);
            actions(w);
            for _ in 0..3 {
                headless::press(Key::DownArrow);
            }
        },
    ));
    stages.push((
        "show a long launch error",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(300) {
                return false;
            }
            contact(w, 3);
            // Only the error text is injected. Keep the chosen contact, model
            // editor and keyboard focus while the viewport shortens.
            w.global::<LaunchHub>().set_error(
                (1..=10)
                    .map(|i| format!("Check {i:02} of 10. Choose a writable project folder."))
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into(),
            );
            true
        }),
    ));
    stages.push(capture(
        out,
        "launch-error",
        |_| true,
        |w| {
            check(
                !w.global::<LaunchHub>().get_error().is_empty(),
                "error still visible",
            );
            contact(w, 3);
            actions(w);
            error_edge(w, false);
        },
    ));
    stages.push(capture(
        out,
        "error-end",
        |_| true,
        |w| {
            contact(w, 3);
            error_edge(w, true);
            actions(w);
            if let Some(((x, y, width, height), _)) = contact_bounds(w, 3) {
                headless::wheel(x + width / 2., y + height / 2., 1600.);
            }
        },
    ));
    stages.push(settled("wheel away from the active row", |w| {
        check(
            contact_bounds(w, 0).is_some_and(|(row, clips)| within(&row, &clips[0]))
                && w.global::<LaunchHub>().get_current() == 3,
            "wheel to the first contact without changing selection",
        );
        to_effort();
    }));
    stages.push(settled("return from Effort without resizing", |w| {
        // i18n: New chat, reasoning effort selector label
        focus(w, &clarp_core::tr!("Effort"));
        to_search();
    }));
    stages.push(settled("selected contact follows focus", |w| {
        // i18n: New chat, search field for agents
        focus(w, &clarp_core::tr!("Search agents"));
        contact(w, 3);
        to_effort();
    }));
    stages.push(settled("shorten the sheet with Effort focused", |w| {
        w.window()
            .set_size(slint::LogicalSize::new(viewport_of(w).2, 350.));
    }));
    stages.push(settled("tab back into search", |w| {
        // i18n: New chat, reasoning effort selector label
        focus(w, &clarp_core::tr!("Effort"));
        to_search();
    }));
    stages.push(capture(
        out,
        "search-return",
        |_| true,
        |w| {
            error_edge(w, true);
            // i18n: New chat, button to choose another starting directory
            let label = clarp_core::tr!("Change…");
            let action = labelled(&label);
            check(
                action.is_some_and(|button| button.3 > 0. && within(&button, &viewport_of(w))),
                &format!("the folder action stays in the footer after resizing {action:?}"),
            );
            // i18n: New chat, search field for agents
            focus(w, &clarp_core::tr!("Search agents"));
            contact(w, 3);
            w.window()
                .set_size(slint::LogicalSize::new(viewport_of(w).2, 260.));
        },
    ));
    // Below one field plus one row the typing target takes precedence.
    stages.push(settled("keep the search caret visible", |w| {
        shallow_search(w);
        to_effort();
    }));
    stages.push(settled("focus Effort below the list", |w| {
        // i18n: New chat, reasoning effort selector label
        focus(w, &clarp_core::tr!("Effort"));
        to_search();
    }));
    stages.push(capture(
        out,
        "search-priority",
        |_| true,
        |w| {
            error_edge(w, true);
            shallow_search(w);
            if let Some(b) = actions(w) {
                headless::click(b.0 + b.2 / 2., b.1 + b.3 / 2.);
            }
        },
    ));
    stages.push(settled("confirm pointer dismissal", |w| {
        check(
            w.get_overlay().is_empty(),
            "Cancel remains clickable after scrolling the error",
        );
    }));
}
