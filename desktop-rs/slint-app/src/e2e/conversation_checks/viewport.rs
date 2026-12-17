//! The list can keep clipped rows mounted and recycle distant rows.
//! Bring the target into the actual chat before using pointer or pixel probes.
use super::{Stage, check, element, frame, has, ids, layout_proofs};
use crate::{
    Palette,
    e2e::{Rect, rect, within},
    headless,
};
use beauty_compiler::geometry::Box2;
use slint::ComponentHandle;
use std::{cell::Cell, rc::Rc};

#[derive(Default, Clone)]
pub(super) struct Visits {
    scrolled: Rc<Cell<bool>>,
    before: Rc<Cell<Option<Position>>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Position {
    top: Option<f32>,
    following: bool,
    at_end: bool,
}

fn position(reply: &str) -> Position {
    let app = super::app_now();
    let report = app.active_report();
    let chat = frame(&format!("chat:{}", app.active_id()));
    let top = frame(&format!("row:{reply}"))
        .zip(chat)
        .filter(|(r, c)| r.1 < c.1 + c.3 && r.1 + r.3 > c.1)
        .map(|(r, c)| r.1 - c.1);
    Position {
        top,
        following: report.follows,
        at_end: report.at_end,
    }
}

impl Visits {
    pub(super) fn before_toggle(&self, reply: &str) {
        self.before.set(Some(position(reply)));
    }

    pub(super) fn folded(&self, reply: &str) {
        self.check_position(reply, position(reply), true);
    }

    fn check_position(&self, reply: &str, now: Position, folding: bool) {
        let before = self.before.take().expect("recorded work toggle");
        // A fold can shorten the list enough to clamp the scroll offset.
        // Otherwise a reader above the end should keep the same anchor.
        let stable = if before.following {
            now.following && now.at_end
        } else if folding && now.at_end {
            true
        } else {
            !now.following
                && before
                    .top
                    .is_none_or(|y| now.top.is_some_and(|top| (top - y).abs() <= 1.))
        };
        check(
            stable,
            &format!(
                "{reply} settled before any probe scroll, folding={folding}: {before:?} to {now:?}"
            ),
        );
    }

    pub(super) fn resume(&self, app: &crate::App) {
        self.folded("f-1");
        if self.scrolled.get() && !app.active_report().reading_the_end() {
            app.to_latest();
        }
    }

    pub(super) fn hover(&self, reply: &'static str) -> Stage {
        self.clone().reveal(reply, None)
    }

    pub(super) fn expanded(&self, reply: &'static str, last_band: &'static str) -> Stage {
        self.clone().reveal(reply, Some(last_band))
    }

    fn reveal(self, reply: &'static str, last_band: Option<&'static str>) -> Stage {
        let mut settled = None;
        let mut sought = false;
        let mut released = false;
        let mut seen = None;
        let stage = if last_band.is_some() {
            "paint the expanded work"
        } else {
            "hover the visible reply"
        };
        (
            stage,
            Box::new(move |app, window, _| {
                if last_band.is_some_and(|id| !has(id)) {
                    return false;
                }
                let Some(chat) = frame(&format!("chat:{}", app.active_id())) else {
                    return false;
                };
                // A layout pass can move the old anchor after the rows
                // enter the model. Inspect a stable frame before seeking.
                if last_band.is_some() && self.before.get().is_some() {
                    let now = position(reply);
                    let draw = headless::frames_drawn();
                    if settled
                        .replace((now, draw))
                        .is_none_or(|(last, n)| last != now || n >= draw)
                    {
                        return false;
                    }
                    self.check_position(reply, now, false);
                }
                let row = frame(&format!("row:{reply}"));
                let end = match last_band {
                    Some(id) => frame(&format!("work-box:{id}")),
                    None => row,
                };
                let Some((body, tail)) = row
                    .zip(end)
                    .filter(|(a, b)| within(a, &chat) && within(b, &chat))
                else {
                    seen = None;
                    if !sought && let Some(index) = ids().iter().position(|id| id == reply) {
                        eprintln!("reveal {reply}: row {row:?}, end {end:?}, chat {chat:?}");
                        self.scrolled.set(true);
                        app.scroll_to_row(index);
                        sought = true;
                    }
                    return false;
                };

                // The item tree can be newer than frame_rgb(). Re-aim if layout
                // moved the row and require a later draw at the same position.
                let drawn = headless::frames_drawn();
                let geometry = (chat, body, tail);
                let Some((_, first)) = seen.filter(|(old, _)| *old == geometry) else {
                    if last_band.is_none() && (!sought || released) {
                        headless::pointer_move(body.0 + body.2 / 2., body.1 + body.3 / 2.);
                    }
                    seen = Some((geometry, drawn));
                    return false;
                };
                if drawn <= first {
                    return false;
                }
                if sought && !released {
                    // A row seek can correct its estimate for 20 more frames.
                    // End just this probe's seek without changing the offset,
                    // then aim again on a fresh layout before toggling work.
                    app.scroll_by(0.);
                    released = true;
                    seen = None;
                    return false;
                }
                if last_band.is_none() {
                    let Some(copy) = element(&format!("msg-copy:{reply}")) else {
                        return false;
                    };
                    let button @ (x, y, w, h) = rect(&copy);
                    layout_proofs::icons::copy(window, reply, Box2(x, y, w, h));
                    let ink = layout_proofs::icon_ink(
                        window,
                        Box2(x, y, w, h),
                        window.global::<Palette>().get_muted(),
                    );
                    check(
                        copy.computed_opacity() > 0.
                            && within(&button, &chat)
                            && frame(&format!("msg-fork:{reply}")).is_none()
                            && ink >= 4,
                        &format!(
                            "{reply} exposes Copy on hover with no Fork button, {ink} interior ink pixels"
                        ),
                    );
                }
                println!(
                    "{stage} {reply}: row {body:?}, end {tail:?}, chat {chat:?}, frames {first} to {drawn}"
                );
                true
            }),
        )
    }
}

/// The reply and its bands can fit together, yet Jump to latest can
/// cover a bottom corner. Inspect the exposed paint, then return to
/// the action targets at their original position before folding.
pub(super) fn outline(ids: &'static [&'static str], out: String) -> Stage {
    let mut stable = None;
    let mut saved: Option<(f32, f32)> = None;
    let mut returning = false;
    (
        "inspect the unobscured work outline",
        Box::new(move |app, window, elapsed| {
            if elapsed < std::time::Duration::from_millis(350) {
                return false;
            }
            let pane = app.active_id();
            let Some(chat) = frame(&format!("chat:{pane}")) else {
                return false;
            };
            let band = |id| frame(&format!("work-box:{id}"));
            let Some((first, last)) = band(ids[0]).zip(band(ids[ids.len() - 1])) else {
                return false;
            };
            let jump = frame(&format!("jump-latest:{pane}"));
            let geometry = (first, last, jump, chat);
            let drawn = headless::frames_drawn();
            if stable
                .replace((geometry, drawn))
                .is_none_or(|(old, n)| old != geometry || n >= drawn)
                || !within(&first, &chat)
                || !within(&last, &chat)
            {
                return false;
            }
            let top = first.1;
            let bottom = last.1 + last.3;
            if let Some((a, b)) = saved
                && returning
            {
                if (a - top).abs() > 0.51 || (b - bottom).abs() > 0.51 {
                    return false;
                }
                check(
                    true,
                    &format!("restored {ids:?} to {top}..{bottom} after sampling"),
                );
                return true;
            }
            let panel = Box2(first.0, top, first.2, bottom - top);
            if let Some((_, y, _, _)) =
                jump.filter(|j| !panel.separates(Box2(j.0, j.1, j.2, j.3), 8.))
            {
                if saved.is_none() {
                    saved = Some((top, bottom));
                    // Clear the button's rim and shadow too.
                    app.scroll_by(bottom - y + 12.);
                }
                return false;
            }
            let boxed = super::one_box(ids);
            check(
                boxed.is_ok(),
                &format!("work bands {ids:?} share one exposed outline: {boxed:?}"),
            );
            if ids == ["w-1", "w-2"] {
                layout_proofs::activity_summary(window, "w-2");
            }
            if let Some((_, b)) = saved {
                check(
                    bottom < b,
                    &format!("work edge {bottom} is clear of Jump to latest {jump:?}"),
                );
                super::shot(&out, &format!("conversation-{}-outline", ids[0]));
                app.scroll_by(bottom - b);
                returning = true;
                return false;
            }
            true
        }),
    )
}

/// Inside the bubble Copy and Work share a row unless there is room
/// for just one column. In a free gutter they bookend all four actions.
pub(super) fn paired(
    work: Option<Rect>,
    copy: Option<Rect>,
    reply: Option<Rect>,
    scale: f32,
) -> bool {
    let (Some(w), Some(c), Some(r)) = (work, copy, reply) else {
        return false;
    };
    if c.0 >= r.0 + r.2 {
        let chat = frame(&format!("chat:{}", super::app_now().active_id()));
        return w.2 == c.2
            && w.3 == c.3
            && (w.0 - c.0).abs() * scale < 0.01
            && (w.1 - c.1 - 3. * (c.3 + 2.)).abs() * scale < 0.01
            && c.1 >= r.1
            && w.1 + w.3 <= r.1 + r.3
            && chat.is_some_and(|v| within(&c, &v) && within(&w, &v));
    }
    let inline = (w.1 - c.1).abs() * scale < 0.01 && w.0 >= c.0 + c.2;
    let vertical = (w.0 - c.0).abs() * scale < 0.01 && w.1 >= c.1 + c.3 && r.2 < 2. * w.2 + 32.;
    (inline || vertical)
        && w.2 == c.2
        && w.3 == c.3
        && w.0 + w.2 < r.0 + r.2
        && w.1 >= r.1
        && w.1 + w.3 <= r.1 + r.3
        && within(&c, &r)
}

/// On compact layouts test the real hit area, including any overlap
/// from the scrollbar. The next stage requires a matching Host request.
pub(super) fn stop(id: &str) {
    let key = format!("box-stop:{id}");
    let chat = frame(&format!("chat:{}", super::app_now().active_id()));
    let (Some(chat), Some(button)) = (chat, frame(&key)) else {
        return check(false, "missing Stop in the running box");
    };
    check(
        within(&button, &chat),
        &format!("Stop {button:?} is inside the chat {chat:?}"),
    );
    if chat.2 < 250. {
        headless::click(button.0 + button.2 / 2., button.1 + button.3 / 2.);
        println!("clicked Stop by pointer");
    } else {
        check(super::press(&key), "the box's Stop is drawn and pressed");
    }
}
