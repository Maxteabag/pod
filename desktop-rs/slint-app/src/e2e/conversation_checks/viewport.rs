//! The list can keep clipped rows mounted and recycle distant rows.
//! Bring the target into the actual chat before using pointer or pixel probes.
use super::{Stage, check, element, frame, has, ids, layout_proofs};
use crate::{
    Palette,
    e2e::{rect, within},
    headless,
};
use beauty_compiler::geometry::Box2;
use slint::ComponentHandle;

pub(super) fn hover(reply: &'static str) -> Stage {
    reveal(reply, None)
}

pub(super) fn expanded(reply: &'static str, last_band: &'static str) -> Stage {
    reveal(reply, Some(last_band))
}

fn reveal(reply: &'static str, last_band: Option<&'static str>) -> Stage {
    let mut sought = false;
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
                if last_band.is_none() {
                    headless::pointer_move(body.0 + body.2 / 2., body.1 + body.3 / 2.);
                }
                seen = Some((geometry, drawn));
                return false;
            };
            if drawn <= first {
                return false;
            }
            if last_band.is_none() {
                let Some(copy) = element(&format!("msg-copy:{reply}")) else {
                    return false;
                };
                let button @ (x, y, w, h) = rect(&copy);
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
