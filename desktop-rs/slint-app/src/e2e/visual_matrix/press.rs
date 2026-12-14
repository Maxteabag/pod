//! Use the busy composer’s Stop button. Cancel the press outside the target so this
//! check cannot submit a message or change the rest of the picker fixture.
use crate::e2e::{Rect, Stage, check, live_checks, native_ui_checks::element, posts, rect};
use crate::{AppWindow, Palette, headless};
use serde_json::json;
use slint::{
    ComponentHandle, LogicalPosition,
    platform::{PointerEventButton, WindowEvent},
};
use std::{fs, time::Duration};

fn key() -> Option<Rect> {
    element("composer-stop").as_ref().map(rect)
}

fn glyph(w: &AppWindow, out: &str, state: &str, bounds: Rect) -> Result<f32, String> {
    let path = format!("{out}/key-{state}.png");
    headless::save_frame(&path)?;
    let frame = image::open(&path).map_err(|e| e.to_string())?.into_rgb8();
    let factor = w.window().scale_factor();
    let px = |n: f32| (n * factor).round() as u32;
    let (x, y, width, height) = bounds;
    let (l, t, r, b) = (px(x), px(y), px(x + width), px(y + height));
    if r > frame.width() || b > frame.height() || r <= l || b <= t {
        return Err(format!("offscreen Stop key {bounds:?}"));
    }
    image::imageops::crop_imm(&frame, l, t, r - l, b - t)
        .to_image()
        .save(format!("{out}/face-{state}.png"))
        .map_err(|e| e.to_string())?;
    let fg = w.global::<Palette>().get_danger();
    let mut sum = 0;
    let mut count = 0;
    // Sample the middle half to exclude the key's rim, floor and corners.
    for j in t + (b - t) / 4..b - (b - t) / 4 {
        for i in l + (r - l) / 4..r - (r - l) / 4 {
            if frame
                .get_pixel(i, j)
                .0
                .into_iter()
                .zip([fg.red(), fg.green(), fg.blue()])
                .all(|(v, w)| v.abs_diff(w) <= 30)
            {
                sum += j - t;
                count += 1;
            }
        }
    }
    if count < 16 {
        return Err(format!("{state}: missing Stop icon ({count} pixels)"));
    }
    Ok(sum as f32 / count as f32 / factor)
}

pub(super) fn exercise(stages: &mut Vec<Stage>, out: &str) {
    for reduced in [false, true] {
        let mut start = None;
        let out = out.to_owned();
        let mode = if reduced { "reduced" } else { "normal" };
        stages.push(("key travel", Box::new(move |_,w,elapsed|{
            if start.is_none() {
                if elapsed<Duration::from_millis(400) {return false}
                let Some(area)=key() else{return false};
                let position=LogicalPosition::new(area.0+area.2/2.,area.1+area.3/2.);
                let first=glyph(w,&out,&format!("{mode}-rest"),area);
                headless::pointer_move(position.x,position.y);
                w.window().dispatch_event(WindowEvent::PointerPressed {position,button:PointerEventButton::Left});
                start=Some((headless::frames_drawn(),area,first,elapsed));
                return false;
            }
            let (frame,area,baseline,since)=start.as_ref().unwrap();
            if headless::frames_drawn() <= *frame || elapsed-*since<Duration::from_millis(400){return false}
            let held=glyph(w,&out,&format!("{mode}-pressed"),*area);
            check(key().as_ref()==Some(area),"held key keeps its hit target");
            let expected=if !reduced && w.global::<crate::Design>().get_tactile(){2.}else{0.};
            let delta=match (baseline,&held) {
                (Ok(a),Ok(b))=>Some(b-a),
                _=>None
            };
            check(w.global::<crate::ChatLook>().get_reduced_motion()==reduced && delta.is_some_and(|dy|(dy-expected).abs() < 0.3),
                &format!("{mode} Stop travel {delta:?}, expected {expected}px ({baseline:?}, {held:?})"));
            let stats=json!({"reduced":reduced,"expected":expected,"delta":delta,"hitBox":area});
            fs::write(format!("{out}/key-{mode}.json"),stats.to_string()).unwrap();
            let position=LogicalPosition::new(area.0-24.,area.1-24.);
            headless::pointer_move(position.x,position.y);
            w.window().dispatch_event(WindowEvent::PointerReleased {position,button:PointerEventButton::Left});
            headless::pointer_exit();
            live_checks::set_reduced_motion(!reduced);
            true
        })));
    }
    stages.push((
        "key release",
        Box::new(|app, _, elapsed| {
            if elapsed < Duration::from_millis(400) {
                return false;
            }
            check(
                posts("/stop").is_empty() && posts("/send").is_empty() && app.active_draft() == super::DRAFT,
                "cancelled key did not stop, send or clear the draft",
            );
            true
        }),
    ));
}
