//! Keep the same running clock offscreen as it crosses an hour. Its
//! measured prefix supplies scrollbar and seek geometry until it returns.
use super::{BOX, Stage, check, frame, ids, layout_proofs, row, shot};
use crate::e2e::{
    chrome_layout_checks::descendant,
    gallery::options::text_size,
    native_ui_checks,
    row_overlap_checks::{id_of, rect},
    within,
};
use crate::{App, AppWindow, headless};
use beauty_compiler::geometry::{Box2, desktop::Surface};
use i_slint_core::{
    accessibility::AccessibleStringProperty,
    item_tree::ItemRc,
    items::{StyledTextItem, TextInput},
    window::WindowInner,
};
use slint::{ComponentHandle, Model};
use std::time::Duration;

#[derive(Default)]
pub(super) enum Rollover {
    #[default]
    Start,
    Away(Sample, bool),
    Returning(Sample, u64),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Sample {
    measured: f32,
    prefix: f32,
    height: f32,
    drawn: Option<f32>,
}

fn sample(app: &App) -> Option<Sample> {
    let index = ids().iter().position(|id| id == BOX)?;
    let starts = app.active_view()?.before;
    let prefix = starts.row_data(index)?;
    let height = starts.row_data(index + 1)? - prefix;
    let measured = app.measured_height(BOX).0?;
    let (_, top, _, h) = frame(&format!("chat:{}", app.active_id()))?;
    let drawn = frame(&format!("row:{BOX}"))
        .filter(|r| r.1 < top + h && r.1 + r.3 > top)
        .map(|r| r.3);
    Some(Sample {
        measured,
        prefix,
        height,
        drawn,
    })
}

impl Sample {
    fn matches(self, old: Self) -> bool {
        (self.measured - old.measured).abs() < 0.1
            && (self.prefix - old.prefix).abs() < 0.1
            && (self.height - old.height).abs() < 0.1
    }
}

// The time belongs inside each work band. An elided stamp can also
// paint its first digit across the bottom-left curve.
pub(super) fn work_timestamps(window: &AppWindow, ids: &[&str], panel: Surface) {
    if hours() == Some(10) && matches!(ids, ["w-0"] | ["w-1", "w-2"]) {
        timestamps(&super::app_now(), window, ids, Some(panel));
    }
}

fn timestamps(app: &App, window: &AppWindow, ids: &[&str], panel: Option<Surface>) {
    let root = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let Some(chat) = descendant(&root, &format!("chat:{}", app.active_id())) else {
        return check(false, "missing active transcript");
    };
    for &id in ids {
        let expected = if matches!(id, "w-1" | "w-2") {
            "10:01 AM"
        } else {
            "10:00 AM"
        };
        let Some(row) = descendant(&chat, &format!("row:{id}")) else {
            check(false, &format!("missing message {id}"));
            continue;
        };
        let Some(stamp) = descendant(&row, &format!("status:{id}")) else {
            check(false, &format!("missing timestamp on {id}"));
            continue;
        };
        let area = rect(&stamp);
        let value = stamp
            .accessible_string_property(AccessibleStringProperty::Label)
            .unwrap_or_default();
        // ICU can choose a nonbreaking space. Keep it for shaping.
        let needed = text_size(&stamp, &value);
        let tolerance = 0.51 / window.window().scale_factor();
        check(
            value.replace(['\u{202f}', '\u{a0}'], " ") == expected
                && stamp.is_visible()
                && within(&area, &rect(&row))
                && within(&area, &rect(&chat))
                && needed.is_some_and(|(w, h)| w <= area.2 + tolerance && h <= area.3 + tolerance),
            &format!(
                "full {expected} timestamp on {id} shapes {value:?} to {needed:?} in {area:?}"
            ),
        );
        if let Some(surface) = panel {
            let clock = Surface {
                bounds: Box2(area.0, area.1, area.2, area.3),
                radius: 0.,
            };
            let clearance = surface.clearance(clock);
            check(
                clearance >= 2. - tolerance,
                &format!("timestamp on {id} clears the work outline by {clearance:.2}px"),
            );
        }
        if matches!(id, "w-0" | "w-1") {
            // Moving the pointer changes the opacity, never the hit box.
            let pill = layout_proofs::reply_pill(window, &app.active_id(), id);
            let first = row.visit_descendants(|item| {
                if item.is_visible()
                    && (item.downcast::<TextInput>().is_some()
                        || item.downcast::<StyledTextItem>().is_some())
                {
                    std::ops::ControlFlow::Break(rect(item))
                } else {
                    std::ops::ControlFlow::Continue(())
                }
            });
            check(
                pill.zip(first)
                    .is_some_and(|(p, t)| p.bottom() + 2. <= t.1 && t.2 > 0. && t.3 > 0.),
                &format!("work copy action {pill:?} clears the first line {first:?} in {id}"),
            );
        }
    }
}

fn check_font(window: &AppWindow) {
    let family = window.global::<crate::Palette>().get_code_family();
    check(
        std::env::var("CLARP_CHECK_CODE_FONT").as_deref() == Ok(family.as_str()),
        &format!("long rollover uses the requested code font {family}"),
    );
}

fn hours() -> Option<i64> {
    match std::env::var("CLARP_TEST_WORK_ROLLOVER").as_deref() {
        Ok("1") => Some(1),
        Ok("10") => Some(10),
        _ => None,
    }
}

impl Rollover {
    pub(super) fn started_at(app: &App, now: i64) -> i64 {
        let elapsed = if let Some(hour) = hours() {
            hour * 3_600_000 - 6_000
        } else if app.engine.borrow().panes().pane_count() > 1 {
            3_616_000
        } else {
            16_000
        };
        now - elapsed
    }

    pub(super) fn ready(&mut self, app: &App, window: &AppWindow, out: &str) -> bool {
        let Some(hour) = hours() else {
            return true;
        };
        let Some(sample) = sample(app) else {
            return false;
        };
        let meta = row(BOX).expect("mounted clock").live.meta;
        let draw = headless::frames_drawn();
        match *self {
            Self::Start => {
                if sample.drawn.is_none() || (sample.measured - sample.height).abs() > 0.5 {
                    return false;
                }
                check(
                    meta.starts_with(if hour == 1 { "59:" } else { "9:59:" }),
                    &format!("clock starts below hour {hour} at {meta}, {sample:?}"),
                );
                let chat = frame(&format!("chat:{}", app.active_id()));
                let expected = if hour == 1 { 122. } else { 76. };
                check(
                    chat.is_some_and(|r| (r.2 - expected).abs() <= 1.),
                    &format!("rollover uses the intended split {chat:?}"),
                );
                app.scroll_by(-sample.prefix);
                *self = Self::Away(sample, false);
            }
            Self::Away(old, hidden) => {
                if !meta.starts_with(&format!("{hour}:00:")) {
                    if sample.drawn.is_none() && !hidden {
                        check(
                            sample.matches(old),
                            &format!("clock already offscreen before the hour {meta}, {sample:?}"),
                        );
                        *self = Self::Away(old, true);
                    }
                    return false;
                }
                check(
                    hidden && sample.drawn.is_none() && sample.matches(old),
                    &format!("offscreen rollover {meta} preserves the measured prefix {sample:?}"),
                );
                if hour == 10 {
                    check_font(window);
                    timestamps(app, window, &["r1", "r2"], None);
                    shot(out, "conversation-clock-stamps");
                }
                app.to_latest();
                *self = Self::Returning(old, draw);
            }
            Self::Returning(old, n) => {
                let Some(h) = sample.drawn else {
                    return false;
                };
                // Keyboard navigation uses the card's report. A delegate
                // recreated on return can paint before it reports its box.
                if draw <= n
                    || !app.active_report().reading_the_end()
                    || crate::artifacts_view::card_rect(app, BOX)
                        .is_none_or(|(_, _, _, height)| (height - h).abs() > 0.5)
                {
                    return false;
                }
                check(
                    sample.matches(old) && (h - old.drawn.unwrap()).abs() <= 0.5,
                    &format!("clock returns at the original painted height {meta}, {sample:?}"),
                );
                return true;
            }
        }
        false
    }
}

// A split may show the same session twice. Only the active pane can
// receive this click or establish that the probe has reached the end.
fn visible_writing_row(app: &App, window: &AppWindow) -> Option<ItemRc> {
    let root = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let chat = descendant(&root, &format!("chat:{}", app.active_id()))?;
    let row = descendant(&chat, &format!("row:{BOX}"))?;
    let area = rect(&row);
    (row.is_visible() && area.2 > 0. && area.3 > 0. && within(&area, &rect(&chat))).then_some(row)
}

/// The short split also exercises the actual key target after the row
/// has been recycled. Other scenes retain the ordinary focus check.
pub(super) fn focused(out: String) -> Stage {
    let mut clicked = false;
    (
        "focus the writing row",
        Box::new(move |app, window, elapsed| {
            let Some(boxed) = row(BOX) else {
                return false;
            };
            if clicked {
                if !boxed.live.expanded {
                    return false;
                }
                check(
                    super::has("live:it-1"),
                    "the pointer opened the writing row through its O hint",
                );
                headless::pointer_exit();
                crate::artifacts_view::toggle_live(app, BOX);
                return true;
            }
            if elapsed < Duration::from_millis(450) {
                return false;
            }
            let Some(card) = visible_writing_row(app, window) else {
                return false;
            };
            check(
                crate::artifacts_view::selected(app).as_deref() == Some(BOX),
                "K selects the writing row",
            );
            if app.engine.borrow().panes().pane_count() > 1 {
                let hour = hours().unwrap_or(1);
                check(
                    boxed.live.meta.starts_with(&format!("{hour}:00:")),
                    &format!(
                        "the focused split displays hour {hour} in {}",
                        boxed.live.meta
                    ),
                );
            }
            layout_proofs::running_header(window, &boxed, true);
            shot(&out, "conversation-03-focus");
            if hours().is_none() {
                return true;
            }
            let Some(button) = card.visit_descendants(|item| {
                if item.is_visible()
                    && id_of(item).as_deref() == Some("key-hint")
                    && item
                        .accessible_string_property(AccessibleStringProperty::Label)
                        .as_deref()
                        == Some("O Expand")
                {
                    std::ops::ControlFlow::Break(item.clone())
                } else {
                    std::ops::ControlFlow::Continue(())
                }
            }) else {
                check(false, "no visible O Expand control");
                return true;
            };
            let area = rect(&button);
            check(
                area.2 > 0. && area.3 > 0. && within(&area, &rect(&card)),
                &format!("O hit box {area:?} stays inside the writing row"),
            );
            clicked = true;
            // The surrounding writing card also expands on click.
            headless::click_with_press_check(area.0 + area.2 / 2., area.1 + area.3 / 2., || {
                check(
                    native_ui_checks::pressed_in(&button),
                    "the O Expand hint owns the press inside the writing row",
                );
            });
            false
        }),
    )
}

/// K can issue several incremental seeks, including one after its card
/// first becomes visible. Deliver the fake Host's next update only once
/// the requested return to the end has actually painted.
pub(super) fn back_to_live() -> Stage {
    let mut requested = None;
    (
        "finish card navigation before changing the live row",
        Box::new(move |app, window, _| {
            if crate::artifacts_view::seeking() {
                return false;
            }
            let Some(frame) = requested else {
                crate::artifacts_view::leave(app);
                app.to_latest();
                requested = Some(headless::frames_drawn());
                return false;
            };
            if headless::frames_drawn() <= frame || !app.active_report().reading_the_end() {
                return false;
            }
            if visible_writing_row(app, window).is_none() {
                return false;
            }
            check(
                row(BOX).is_some_and(|r| r.live.title == "Writing…"),
                "the writing row is drawn at the live edge after K",
            );
            true
        }),
    )
}
