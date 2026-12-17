//! Check the app's displayed frame against a pair of synchronous software
//! renders. Keep the subtitle in layout while removing only its glyphs.
use super::{
    AppWindow, Color, ComplexText, ItemRc, Palette, SimpleText, bounds, check, desktop, rect, visit,
};
use slint::{ComponentHandle, Model, Rgba8Pixel, SharedPixelBuffer};

fn matches(item: &ItemRc, text: &str, color: Color) -> bool {
    item.is_visible()
        && (item.downcast::<SimpleText>().is_some_and(|t| {
            let t = t.as_pin_ref();
            t.text() == text && t.color().color() == color
        }) || item.downcast::<ComplexText>().is_some_and(|t| {
            let t = t.as_pin_ref();
            t.text() == text && t.color().color() == color
        }))
}

type Snapshot = SharedPixelBuffer<Rgba8Pixel>;

fn pixel(image: &Snapshot, x: i32, y: i32) -> Option<[u8; 3]> {
    let (x, y) = (u32::try_from(x).ok()?, u32::try_from(y).ok()?);
    if x >= image.width() || y >= image.height() {
        return None;
    }
    let p = image.as_slice()[(y * image.width() + x) as usize];
    // Window snapshots are straight RGBA. The displayed frame is premultiplied.
    Some([p.r, p.g, p.b].map(|v| ((u16::from(v) * u16::from(p.a) + 127) / 255) as u8))
}

fn capture(
    w: &AppWindow,
    item: &ItemRc,
    row: &crate::MessageRow,
    muted: Color,
) -> Option<(Snapshot, Snapshot)> {
    let rows = crate::app()?.active_messages()?;
    let (index, original) = rows
        .iter()
        .enumerate()
        .find(|(_, r)| r.id == row.id && r.live.secondary == row.live.secondary)?;
    let area = rect(item);
    let mut blank = original.clone();
    // Nonempty whitespace keeps the same Text, font, line height and color.
    // No event loop iteration can run between the two model writes. Restore
    // the original row before propagating even a failed snapshot.
    blank.live.secondary = " ".into();
    rows.set_row_data(index, blank);
    let without = w.window().take_snapshot();
    let same_slot = rect(item) == area && matches(item, " ", muted);
    rows.set_row_data(index, original);
    let restored = w.window().take_snapshot();
    if !same_slot || rect(item) != area || !matches(item, &row.live.secondary, muted) {
        return None;
    }
    Some((without.ok()?, restored.ok()?))
}

pub(super) fn verify(
    w: &AppWindow,
    panel: &ItemRc,
    row: &crate::MessageRow,
    frame: &image::RgbImage,
) {
    let muted = w.global::<Palette>().get_muted();
    let text = row.live.secondary.as_str();
    let mut found = None;
    visit(panel, &mut |child| {
        if matches(child, text, muted) {
            found = Some(child.clone());
        }
        found.is_some()
    });
    let Some(item) = found else {
        return check(false, &format!("missing visible subtitle {text:?}"));
    };
    let area = bounds(panel);
    let line = bounds(&item);
    let scale = w.window().scale_factor();
    let ink = [muted.red(), muted.green(), muted.blue()];
    let shown = |x: i32, y: i32| frame.get_pixel_checked(x as u32, y as u32).map(|p| p.0);
    check(
        desktop::live_subtitle(area, line, scale, ink, shown),
        &format!("visible subtitle ink for {text:?} at {line:?}"),
    );
    let Some((without, restored)) = capture(w, &item, row, muted) else {
        return check(
            false,
            &format!("could not isolate {text:?} in its original slot"),
        );
    };
    let stable = |x, y| {
        let actual = shown(x, y)?;
        (pixel(&restored, x, y)? == actual).then_some(actual)
    };
    check(
        desktop::live_subtitle_over(area, line, scale, ink, stable, |x, y| pixel(&without, x, y)),
        &format!("restoring the subtitle paints its own strokes for {text:?}"),
    );
}
