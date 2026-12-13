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
        if let Some(title) = f.item("pane-name:") {
            crop(
                "pane",
                Box2(title.0 - 46., title.1 - 12., 296., f.header + 16.),
            );
        }
        // Check visible pixels in the two separate parts of a working row.
        // Merely having the right accent token in the document cannot pass.
        let signal = f
            .item("sidebar-busy:rachel")
            .map_or(0, |b| ink(b, "accent", 5));
        let name = f
            .item("sidebar-name:rachel")
            .map_or(0, |b| ink(b, "chromeText", 25));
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
            crop(
                "readout",
                Box2(
                    meter.0,
                    y,
                    model.right() - meter.0,
                    meter.bottom().max(model.bottom()) - y,
                )
                .pad(9.),
            );
        }
        if let Some(b) = f.item("sidebar-new-chat") {
            crop("header", Box2(b.0 - 12., 0., b.2 + 74., f.header + 62.));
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
                // For a round avatar even a thin ring passes the four axes
                // at full coverage. Sample the middle fifth of each side
                // away from the antialiased corners. Compare with the exact
                // specified ring colour, never the photo or a nearby label.
                let (x, y, dx, dy) = rect(b.pad(3.), scale, &image);
                let role = if name == "seen" { "border" } else { "success" };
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
                ring.push(json!({"name":name,"ink":sides}));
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
        let picker = f
            .item("model-picker")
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
