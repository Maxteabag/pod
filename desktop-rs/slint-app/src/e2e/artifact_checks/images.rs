use super::*;

// ---- images in messages

type ImageState = (String, bool, bool, u32);

/// The image blocks of a row: (gallery, [(alt, loaded, failed, width)]).
fn image_blocks(window: &crate::AppWindow, id: &str) -> Vec<(bool, Vec<ImageState>)> {
    let Some(row) = rows(window).into_iter().find(|r| r.id == id) else { return Vec::new() };
    row.blocks
        .iter()
        .filter(|b| b.kind == "images")
        .map(|b| (b.gallery, b.images.iter().map(|i| (i.alt.to_string(), i.loaded, i.failed, i.image.size().width)).collect()))
        .collect()
}

// Compare tile geometry directly. A solid image replacing its placeholder
// changes the brightness of most scanlines even when nothing moved.
fn tile_bounds(window: &crate::AppWindow, id: &str) -> Option<crate::e2e::Rect> {
    let row = rows(window).into_iter().find(|r| r.id == id)?;
    let block = row.blocks.iter().find(|b| b.kind == "images")?;
    let key = format!("photo:{}:{}:0", app_now().active_id(), block.key);
    crate::e2e::native_ui_checks::element(&key).as_ref().map(crate::e2e::rect)
}

pub(super) fn image_stages(out: &str) -> Vec<Stage> {
    let (out_before, out_after) = (out.to_owned(), out.to_owned());
    let initial = Rc::new(Cell::new(None));
    let before = initial.clone();
    let single_out = out.to_owned();
    let turns = json!({"session": "art-images", "turns": [
        {"id": "im-ask", "role": "user", "text": "Show me the charts"},
        {"id": "im-one", "role": "assistant", "text": "Here is the chart:\n\n![Sales by region](clarp-media://asset/img-chart)\n\nAs you can see, Nordics lead."},
        {"id": "im-gallery", "role": "assistant", "text": "And the rest:\n\n```clarp-gallery\n![Q1](clarp-media://asset/img-a)\n![Q2](/media/img-b)\n![Q3](media/img-c)\n![Q4 (missing)](clarp-media://asset/img-gone)\n```"},
        {"id": "im-away", "role": "assistant", "text": "One from the web:\n\n![A tracker](https://tracker.example/p.png)"},
        {"id": "im-slow", "role": "assistant", "text": "The last one is large:\n\n![Slow chart](clarp-media://asset/img-slow)"},
    ]});
    let mut stages = load_chat("art-images", &[]);
    stages.extend::<Vec<Stage>>(vec![
        ("image turns", Box::new(move |_, _, _| {
            check(control("/__control/turns", &turns).is_ok(), "the Host takes replies with images");
            true
        })),
        ("images placed", Box::new(move |_, window, elapsed| {
            let slow = image_blocks(window, "im-slow");
            if slow.is_empty() || elapsed < Duration::from_millis(300) {
                return elapsed > Duration::from_secs(4) && { check(false, "a reply's image shows as an image block"); true };
            }
            let Some(bounds) = tile_bounds(window, "im-gallery").zip(tile_bounds(window, "im-slow")) else { return false };
            // The slow one is still on its way: its space is already kept.
            check(slow[0].1.first().is_some_and(|(alt, loaded, failed, _)| alt == "Slow chart" && !loaded && !failed), &format!("an image on its way keeps its caption, not yet loaded: {slow:?}"));
            before.set(Some(bounds));
            shot(&out_before, "artifacts-16a-images-loading");
            true
        })),
        ("images load", Box::new(move |_, window, elapsed| {
            let slow = image_blocks(window, "im-slow");
            let loaded = slow.first().is_some_and(|b| b.1.first().is_some_and(|i| i.1));
            if !loaded || elapsed < Duration::from_millis(500) {
                return elapsed > Duration::from_secs(6) && { check(false, "the slow image arrives"); true };
            }
            let gallery = image_blocks(window, "im-gallery");
            // Gallery decodes can finish after the slow chart. Keep the same
            // deadline and check all four results once each tile has settled.
            if elapsed < Duration::from_secs(6) && gallery.first().is_some_and(|g| g.1.iter().any(|i| !i.1 && !i.2)) {
                return false;
            }
            let tiles: Vec<(String, bool, bool)> = gallery.first().map(|g| g.1.iter().map(|(a, l, f, _)| (a.clone(), *l, *f)).collect()).unwrap_or_default();
            check(gallery.first().is_some_and(|g| g.0) && tiles == [("Q1".into(), true, false), ("Q2".into(), true, false), ("Q3".into(), true, false), ("Q4 (missing)".into(), false, true)],
                &format!("a gallery of four, the missing one marked: {tiles:?}"));
            let away = image_blocks(window, "im-away");
            check(away.first().is_some_and(|b| b.1.first().is_some_and(|i| i.2 && !i.1)), &format!("an image not on the Host is not fetched: {away:?}"));
            let bounds = tile_bounds(window, "im-gallery").zip(tile_bounds(window, "im-slow"));
            check(report().at_end && bounds.is_some() && bounds == initial.get(),
                &format!("gallery and slow image stay in place: {:?} to {bounds:?}", initial.get()));
            shot(&out_after, "artifacts-16-images");
            headless::wheel(360., 400., 20000.);
            true
        })),
        ("first image in view", Box::new(move |_, window, elapsed| {
            // Only visible rows retain decoded images. Bring the single
            // chart into the viewport before checking its decoded width.
            if report().top != 0 || elapsed < Duration::from_millis(300) {
                return false;
            }
            let one = image_blocks(window, "im-one");
            if !one.first().and_then(|b| b.1.first()).is_some_and(|i| i.1 || i.2) {
                return false;
            }
            check(one.len() == 1 && !one[0].0 && one[0].1 == [("Sales by region".to_owned(), true, false, 400)], &format!("a single image, fetched from the Host: {one:?}"));
            check(crate::e2e::requests("GET", "/media/img-chart").last().is_some_and(|r| r["authorization"] == "Bearer probe-token"), "images come from the Host with the app's token");
            check(crate::e2e::requests("GET", "/p.png").is_empty(), "and nothing is fetched from the web");
            shot(&single_out, "artifacts-16b-single-image");
            true
        })),
    ]);
    stages
}
