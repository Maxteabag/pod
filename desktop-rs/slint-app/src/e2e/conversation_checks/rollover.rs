//! Keep the same running clock offscreen as it crosses an hour. Its
//! measured prefix supplies scrollbar and seek geometry until it returns.
use super::{BOX, Stage, check, element, frame, ids, layout_proofs, row, shot};
use crate::{App, headless};
use slint::Model;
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

impl Rollover {
    fn enabled() -> bool {
        std::env::var("CLARP_TEST_WORK_ROLLOVER").as_deref() == Ok("1")
    }

    pub(super) fn started_at(app: &App, now: i64) -> i64 {
        let elapsed = if Self::enabled() {
            3_594_000
        } else if app.engine.borrow().panes().pane_count() > 1 {
            3_616_000
        } else {
            16_000
        };
        now - elapsed
    }

    pub(super) fn ready(&mut self, app: &App) -> bool {
        if !Self::enabled() {
            return true;
        }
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
                    meta.starts_with("59:"),
                    &format!("clock starts below one hour {meta}, {sample:?}"),
                );
                let chat = frame(&format!("chat:{}", app.active_id()));
                check(
                    chat.is_some_and(|r| (r.2 - 122.).abs() <= 1.),
                    &format!("rollover uses the intended split {chat:?}"),
                );
                app.scroll_by(-sample.prefix);
                *self = Self::Away(sample, false);
            }
            Self::Away(old, hidden) => {
                if !meta.starts_with("1:00:") {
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
            check(
                crate::artifacts_view::selected(app).as_deref() == Some(BOX),
                "K selects the writing row",
            );
            layout_proofs::running_header(window, &boxed, true);
            shot(&out, "conversation-03-focus");
            if !Rollover::enabled() {
                return true;
            }
            let id = format!("row:{BOX}");
            let Some(button) = element(&id).and_then(|r| {
                r.query_descendants()
                    .match_predicate(|e| {
                        e.accessible_id().is_some_and(|id| id == "key-hint")
                            && e.accessible_label()
                                .is_some_and(|label| label == "O Expand")
                    })
                    .find_first()
            }) else {
                check(false, "no visible O Expand control");
                return true;
            };
            let area = crate::e2e::rect(&button);
            check(
                frame(&id).is_some_and(|r| crate::e2e::within(&area, &r)),
                &format!("O hit box {area:?} stays inside the writing row"),
            );
            clicked = true;
            headless::click(area.0 + area.2 / 2., area.1 + area.3 / 2.);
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
        Box::new(move |app, _, _| {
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
            check(
                super::frame(&format!("row:{BOX}"))
                    .zip(super::frame(&format!("chat:{}", app.active_id())))
                    .is_some_and(|(row, chat)| crate::e2e::within(&row, &chat)),
                "the writing row is drawn at the live edge after K",
            );
            true
        }),
    )
}
