//! Recheck the actual pixel buffer and write lossless, unscaled crops.
//! Run against one or more dense-fixture directories, including old binaries.
//! The evidence is written before the process returns a failing status.
use beauty_compiler::geometry::{Box2, Frame};
use image::{RgbImage, imageops::crop_imm};
use serde_json::{Value, json};
use std::{env, fs, path::Path, process::ExitCode};

fn rect(b: Box2, scale: f32, image: &RgbImage) -> (u32, u32, u32, u32) {
    let px = |x: f32| (x * scale).round() as u32;
    let x = px(b.0).min(image.width());
    let y = px(b.1).min(image.height());
    let r = px(b.right()).min(image.width());
    let t = px(b.bottom()).min(image.height());
    (x, y, r.saturating_sub(x), t.saturating_sub(y))
}

// The first renderer does not expose popup trees. Recover the menu from
// the actual outline so both runs can be compared in physical pixels.
// The dense fixture has 24 models. No ordinary control spans this height.
fn menu_outline(image: &RgbImage, border: [u8; 3], scale: f32) -> Option<Box2> {
    let start = image.width() / 3;
    let mut columns = vec![0u32; image.width() as usize];
    for (i, _, pixel) in image.enumerate_pixels() {
        if i >= start && pixel.0 == border {
            columns[i as usize] += 1;
        }
    }
    let edge = |x: &usize| columns[*x];
    let range = start as usize..columns.len();
    let first = range.clone().max_by_key(edge)?;
    let second = range
        .filter(|x| {
            let gap = x.abs_diff(first) as f32 / scale;
            (220.0..=320.0).contains(&gap)
        })
        .max_by_key(edge)?;
    if columns[second] < image.height() / 4 {
        return None;
    }
    let l = first.min(second) as u32;
    let r = first.max(second) as u32;
    let mut vertical = (0..image.height())
        .filter(|&y| image.get_pixel(l, y).0 == border && image.get_pixel(r, y).0 == border);
    let mut longest = (0u32, 0u32);
    let mut first = vertical.next()?;
    let mut last = first;
    for row in vertical {
        if row > last + 2 {
            first = row;
        }
        last = row;
        if last - first > longest.1 - longest.0 {
            longest = (first, last);
        }
    }
    if longest.1 - longest.0 < image.height() / 4 {
        return None;
    }
    let border_row = |&y: &u32| {
        let count = (l..=r)
            .filter(|&x| image.get_pixel(x, y).0 == border)
            .count();
        count as u32 * 2 > r - l
    };
    let t = (longest.0.saturating_sub(56)..=longest.0 + 2)
        .rev()
        .find(border_row)?;
    let b = (longest.1.saturating_sub(2)..(longest.1 + 56).min(image.height())).find(border_row)?;
    Some(Box2(
        l as f32 / scale,
        t as f32 / scale,
        (r - l + 1) as f32 / scale,
        (b - t + 1) as f32 / scale,
    ))
}

// Keep the portrait and the full inline status in the same native crop.
// The top follows the header, independent of the measured title height.
fn header_crop(title: Box2, text_end: f32, height: f32) -> Box2 {
    let left = title.0 - 46.;
    let top = title.1 + (title.3 - height) / 2.;
    Box2(left, top, 296_f32.max(text_end - left + 12.), height)
}

// Readout ids also occur in archived composer rows. Only controls crossing
// the header's centreline bound the clear span used to detect a stray rim.
fn header_sample(frame: &Frame, text_end: f32) -> Option<(u32, u32, u32)> {
    let toggle = frame.item("header-sidebar-toggle:")?;
    let y = toggle.1 + toggle.3 / 2.;
    let first = [
        "composer-level:",
        "composer-meter:",
        "composer-model:",
        "pane-skills:",
        "pane-artifacts:",
    ]
    .into_iter()
    .filter_map(|key| frame.item(key))
    .filter(|b| b.1 <= y && y < b.bottom())
    .map(|b| b.0)
    .reduce(f32::min)?;
    let pixel = |v: f32| (v * frame.device_scale).round() as u32;
    Some((pixel(text_end + 24.), pixel(first - 24.), pixel(y)))
}

fn capture(dir: &Path, scene: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let read = |ext| dir.join(format!("{scene}.{ext}"));
    let f: Frame = serde_json::from_slice(&fs::read(read("json"))?)?;
    let image = image::open(read("png"))?.into_rgb8();
    let scale = f.device_scale;
    if scale != 2. || f.scene != scene || f.frame == 0 {
        return Err(format!(
            "{scene} expected a fresh 2× frame, got {scale}× #{}",
            f.frame
        )
        .into());
    }
    let w = image.width() as f32 / scale;
    let h = image.height() as f32 / scale;
    let mut faults = f.faults(w, h);
    let spec: Value = serde_json::from_slice(&fs::read(dir.join("case.json"))?)?;
    let ink = |area: Box2, role: &str, tolerance: u8| {
        let rgb =
            beauty_compiler::color::parse_rgb(spec["definition"][role].as_str().unwrap()).unwrap();
        let (x, y, dx, dy) = rect(area, scale, &image);
        (y..y + dy)
            .map(|j| {
                (x..x + dx)
                    .filter(|&i| {
                        image
                            .get_pixel(i, j)
                            .0
                            .into_iter()
                            .zip(rgb)
                            .all(|(a, b)| a.abs_diff(b) <= tolerance)
                    })
                    .count()
            })
            .sum::<usize>()
    };
    let mut details = json!({});
    let mut crops = vec![];
    let mut crop = |key: &str, region: Box2| {
        let (x, y, dx, dy) = rect(region, scale, &image);
        assert!(dx > 0 && dy > 0, "empty {scene}/{key}");
        let file = format!("{scene}-{key}.png");
        crop_imm(&image, x, y, dx, dy)
            .to_image()
            .save(dir.join(&file))
            .unwrap();
        crops.push(json!({"name":key,"file":file,"xywh":[x,y,dx,dy]}));
    };
    let mut ring = vec![];
    if matches!(scene, "workspace" | "composer") {
        // Sample only the clear span after the name, status and policy chip.
        // A misplaced horizontal glint can cross both the name and icons
        // even when every logical rectangle above passes the layout audit.
        let identity = f.item("pane-name:").map(|title| {
            let end = ["pane-subtitle:", "header-policy:"]
                .into_iter()
                .filter_map(|id| f.item(id))
                .map(Box2::right)
                .fold(title.right(), f32::max);
            (title, end)
        });
        if let Some((_, text_end)) = identity
            && let Some((start, end, centre)) = header_sample(&f, text_end)
        {
            let end = end.min(image.width());
            if end > start + 96 && centre > 8 && centre + 8 < image.height() {
                let peak = (centre - 2..=centre + 2)
                    .map(|row| {
                        (start..end)
                            .filter(|&x| {
                                let rgb = image.get_pixel(x, row);
                                [row - 5, row + 5].into_iter().all(|y| {
                                    rgb.0
                                        .into_iter()
                                        .zip(image.get_pixel(x, y).0)
                                        .any(|(a, b)| a.abs_diff(b) > 7)
                                })
                            })
                            .count()
                    })
                    .max()
                    .unwrap_or_default();
                details["headerStrike"] = json!(peak);
                if peak * 3 > (end - start) as usize {
                    faults.push(format!(
                        "header rim crosses the title line for {peak} pixels"
                    ));
                }
            }
        }
        if let Some((title, end)) = identity {
            crop("pane", header_crop(title, end, f.header));
        }
        // Check visible pixels in the two separate parts of a working row.
        // Merely having the right accent token in the document cannot pass.
        let signal = f
            .item("sidebar-busy:rachel")
            .map_or(0, |b| ink(b, "accent", 5));
        let name = f
            .item("sidebar-name:rachel")
            .map_or(0, |b| ink(b, "accent", 25));
        details["signal"] = json!(signal);
        details["name"] = json!(name);
        if signal < 12 || name < 12 {
            faults.push(format!(
                "working row has {signal} accent and {name} name pixels"
            ));
        }
        if let Some(panel) = f.item("composer-surface:") {
            crop("dock", panel.pad(10.));
            crop(
                "corner",
                Box2(panel.right() - 130., panel.bottom() - 75., 140., 86.),
            );
            crop("left", Box2(panel.0 - 10., panel.bottom() - 75., 114., 86.));
            crop(
                "column",
                Box2(panel.0 - 28., panel.1 - 200., panel.2 + 56., 218. + panel.3),
            );
        }
        if let (Some(meter), Some(model)) = (f.item("composer-meter:"), f.item("composer-model:")) {
            let y = meter.1.min(model.1);
            let left = f.item("composer-level:").map_or(meter.0, |bar| bar.0);
            crop(
                "readout",
                Box2(
                    left,
                    y,
                    model.right() - left,
                    meter.bottom().max(model.bottom()) - y,
                )
                .pad(9.),
            );
        }
        if let (Some(field), Some(button)) =
            (f.item("sidebar-search-box"), f.item("sidebar-new-chat"))
        {
            crop(
                "header",
                Box2(field.0 - 8., 0., button.right() - field.0 + 16., f.header),
            );
        }
        if let Some(b) = f.item("explorer-scopes") {
            crop("triage", b.pad(4.));
        }
        if let Some(b) = f.item("list-rooms") {
            crop("rooms", b.pad(4.));
        }
        if let Some(b) = f.item("row-Rachel") {
            crop("sidebar", b.pad(6.));
        }
        if let Some(b) = f.item("row:trip-a") {
            crop("stream", b.pad(12.));
        }
        for (id, name) in [
            ("sidebar-avatar:rachel", "unseen"),
            ("sidebar-avatar:mike", "seen"),
        ] {
            if let Some(b) = f.item(id) {
                crop(name, b.pad(8.));
                // Use textured portraits to catch unloaded images and solid
                // calibration swatches. The native rail fixture separately
                // uses a uniform colour to locate the exact clip boundary.
                let (left, top, width, height) = rect(b, scale, &image);
                let mut colours = std::collections::BTreeSet::new();
                if width >= 16 && height >= 16 {
                    let centre_x = left + width / 2;
                    let centre_y = top + height / 2;
                    for j in centre_y - 8..centre_y + 8 {
                        for i in centre_x - 8..centre_x + 8 {
                            colours.insert(image.get_pixel(i, j).0);
                        }
                    }
                }
                if colours.len() < 16 {
                    faults.push(format!(
                        "{name} portrait · only {} distinct interior colours",
                        colours.len()
                    ));
                }
                // For a round avatar even a thin ring passes the four axes
                // at full coverage. Sample the middle fifth of each side
                // away from the antialiased corners. Compare with the exact
                // specified ring colour, never the photo or a nearby label.
                let (x, y, dx, dy) = rect(b.pad(3.), scale, &image);
                let role = if name == "seen" { "border" } else { "accent" };
                let rgb =
                    beauty_compiler::color::parse_rgb(spec["definition"][role].as_str().unwrap())
                        .unwrap();
                let matching = |x, y| {
                    image
                        .get_pixel(x, y)
                        .0
                        .into_iter()
                        .zip(rgb)
                        .all(|(a, b)| a.abs_diff(b) <= 8)
                };
                let mut sides = [0; 4];
                if dx >= 16 && dy >= 16 {
                    for j in 1..=3 {
                        for i in dx * 2 / 5..dx * 3 / 5 {
                            sides[0] += usize::from(matching(x + i, y + j));
                            sides[1] += usize::from(matching(x + i, y + dy - 1 - j));
                        }
                        for i in dy * 2 / 5..dy * 3 / 5 {
                            sides[2] += usize::from(matching(x + j, y + i));
                            sides[3] += usize::from(matching(x + dx - 1 - j, y + i));
                        }
                    }
                }
                if sides.iter().min().copied().unwrap_or(0) < (dx / 5) as usize {
                    faults.push(format!(
                        "{name} Story ring · incomplete four-side ink {sides:?}"
                    ));
                }
                ring.push(json!({"name":name,"ink":sides,"portraitColours":colours.len()}));
            } else {
                faults.push(format!("missing {name} avatar"));
            }
        }
    } else if scene == "tooltip" {
        let anchor = f.item("sidebar-new-chat").ok_or("missing sidebar")?;
        let hint = f
            .item("tooltip-overlay")
            .unwrap_or(Box2(anchor.0 + anchor.2, 0., 250., 86.));
        crop("layer", hint.pad(26.));
        if f.item("tooltip-overlay").is_some() {
            let paper = ink(hint, "raised", 2);
            let text = ink(hint, "text", 24);
            details["tooltipPaper"] = json!(paper);
            details["tooltipText"] = json!(text);
            let area = hint.2 * hint.3 * scale * scale;
            if (paper as f32) < area * 0.45 || text < 24 {
                faults.push(format!(
                    "tooltip hidden: {paper} background and {text} text pixels"
                ));
            }
        }
    } else {
        let border =
            beauty_compiler::color::parse_rgb(spec["definition"]["border"].as_str().unwrap())
                .unwrap();
        let outline = menu_outline(&image, border, scale);
        if let Some(paint) = outline {
            details["menu"] = json!([paint.0, paint.1, paint.2, paint.3]);
            let limit = beauty_compiler::geometry::picker_limit(h);
            if paint.3 > limit + 0.5 {
                faults.push(format!(
                    "painted model picker {:.1}px exceeds {limit:.1}px at {h:.1}px",
                    paint.3
                ));
            }
            if let Some(item) = f.item("model-picker")
                && ((item.0 - paint.0).abs() > 1.5
                    || (item.1 - paint.1).abs() > 1.5
                    || (item.2 - paint.2).abs() > 1.5
                    || (item.3 - paint.3).abs() > 1.5)
            {
                faults.push(format!(
                    "model picker bounds {item:?} differ from the painted outline {paint:?}"
                ));
            }
        } else {
            faults.push("missing painted model picker outline".into());
        }
        let picker =
            outline
                .or_else(|| f.item("model-picker"))
                .unwrap_or(Box2(w - 600., 0., 460., h));
        crop("menu", picker.pad(14.));
    }
    Ok(
        json!({"scene":scene,"theme":f.theme,"layout":f.layout,"frame":f.frame,
        "deviceScale":scale,"crops":crops,"ring":ring,"ink":details,"faults":faults}),
    )
}

fn main() -> ExitCode {
    let mut failed = false;
    let directories = env::args_os().skip(1).collect::<Vec<_>>();
    assert!(!directories.is_empty(), "pass a dense capture directory");
    for directory in directories {
        let dir = Path::new(&directory);
        let mut reports = vec![];
        let mut previous = 0;
        for scene in ["workspace", "composer", "tooltip", "picker"] {
            let report = match capture(dir, scene) {
                Ok(report) => report,
                Err(error) => json!({"scene":scene,"faults":[error.to_string()]}),
            };
            let frame = report["frame"].as_u64().unwrap_or_default();
            if frame <= previous {
                eprintln!("{} {scene}: no fresh render", dir.display());
                failed = true;
            }
            previous = frame;
            for fault in report["faults"].as_array().unwrap() {
                eprintln!("{} {scene} · {fault}", dir.display());
                failed = true;
            }
            reports.push(report);
        }
        fs::write(
            dir.join("eyes.json"),
            serde_json::to_vec_pretty(&reports).unwrap(),
        )
        .unwrap();
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[test]
fn inline_header_crop_contains_the_last_letter_at_large_type() {
    // Bounds from the 150% tactile and 180% studio captures.
    for (title, end, height) in [
        (Box2(336., 18., 71., 28.), 792., 64.),
        (Box2(556., 20., 73., 32.), 986., 72.),
    ] {
        let crop = header_crop(title, end, height);
        assert!(crop.0 <= title.0 - 40. && crop.right() >= end + 12.);
        assert_eq!((crop.1, crop.bottom()), (0., height));
    }
}

#[test]
fn rim_sample_stops_before_the_first_control_on_the_header_line() {
    // Swiss Editorial at 125%. Sampling up to Skills also counts the
    // model and meter lettering on a perfectly clear header.
    let mut frame: Frame = serde_json::from_value(json!({
        "scene":"workspace", "theme":"swiss-editorial", "layout":"compact",
        "deviceScale":2, "scale":1.25, "frame":1, "pane":"a", "stroke":1, "header":58,
        "items":{
            "header-sidebar-toggle:a":[273,13,32,32],
            "composer-meter:a":[877,13,174,32],
            "composer-model:a":[1057,13,68,32],
            "pane-skills:a":[1129,15,67,28],
            "pane-artifacts:a":[1200,15,114,28]
        }
    }))
    .unwrap();
    let sample = |f: &Frame| header_sample(f, 459.);
    assert_eq!(sample(&frame), Some((966, 1706, 58)));
    frame
        .items
        .insert("composer-level:a".into(), Box2(811., 23., 58., 12.));
    assert_eq!(sample(&frame), Some((966, 1574, 58)));
    frame.items.remove("composer-level:a");
    frame.items.remove("composer-meter:a");
    assert_eq!(sample(&frame), Some((966, 2066, 58)));
    // A legacy model picker below the transcript does not hide the rim.
    frame
        .items
        .insert("composer-model:a".into(), Box2(820., 792., 68., 32.));
    assert_eq!(sample(&frame), Some((966, 2210, 58)));
    frame.items.remove("pane-skills:a");
    assert_eq!(sample(&frame), Some((966, 2352, 58)));
}
