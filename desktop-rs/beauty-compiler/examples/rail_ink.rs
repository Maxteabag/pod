//! Recheck screenshots taken with an actual pointer and native window.
//! The headless tree can describe an overlay that is still hidden by a pane.
use image::{RgbImage, imageops::crop_imm};
use serde_json::json;
use std::{env, fs, path::Path, process::ExitCode};

const RAIL: u32 = 112;
const RIGHT: u32 = 680;

fn changed(before: &RgbImage, after: &RgbImage, left: u32, right: u32, y: u32) -> usize {
    let mut n = 0;
    for j in y.saturating_sub(44)..y + 44 {
        for i in left..right {
            let a = before.get_pixel(i, j);
            let b = after.get_pixel(i, j);
            if a.0.into_iter().zip(b.0).any(|(v, w)| v.abs_diff(w) > 4) {
                n += 1;
            }
        }
    }
    n
}

/// Locate the loopback Host's solid portrait independently of the Slint
/// geometry tree. Even if the clip chops off the outer three pixels, the
/// blue centre and the two remaining sides still identify the avatar.
fn portrait(
    image: &RgbImage,
    color: [u8; 3],
    dir: &Path,
) -> Result<[usize; 4], Box<dyn std::error::Error>> {
    let near = |x, y, rgb: [u8; 3]| {
        image
            .get_pixel(x, y)
            .0
            .into_iter()
            .zip(rgb)
            .all(|(a, b)| a.abs_diff(b) <= 5)
    };
    let (mut l, mut t, mut r, mut b) = (RIGHT, 820, 0, 0);
    for j in 240..820 {
        for i in RAIL..400 {
            if near(i, j, [30, 120, 200]) {
                l = l.min(i);
                r = r.max(i);
                t = t.min(j);
                b = b.max(j);
            }
        }
    }
    if r < l + 50 || b < t + 50 || r > l + 120 || b > t + 120 {
        return Err("expected the large compact portrait in the 2× window".into());
    }
    let mut count = [0; 4];
    for offset in 1..=9 {
        for i in l + 12..r - 12 {
            count[0] += usize::from(near(i, t - offset, color));
            count[1] += usize::from(near(i, b + offset, color));
        }
        for j in t + 12..b - 12 {
            count[2] += usize::from(near(l - offset, j, color));
            count[3] += usize::from(near(r + offset, j, color));
        }
    }
    crop_imm(image, l - 16, (t + b) / 2 - 64, 128, 128)
        .to_image()
        .save(dir.join("portrait.png"))?;
    Ok(count)
}

fn audit(dir: &Path) -> Result<bool, Box<dyn std::error::Error>> {
    let load = |key: &str| image::open(dir.join(format!("{key}.png"))).map(|f| f.into_rgb8());
    let before = load("off")?;
    if before.dimensions() != (2720, 1700) {
        return Err("expected 1360×850 at 2×".into());
    }
    let hex = fs::read_to_string(dir.join("story-color"))?;
    let color = beauty_compiler::color::parse_rgb(hex.trim()).ok_or("bad Story color")?;
    let ring = portrait(&before, color, dir)?;
    let mut pass = ring.iter().all(|&n| n >= 64);
    println!("Story ring ink on top, bottom, left, right {ring:?}");
    let mut rows = vec![];
    for (key, y) in [("new", 46u32), ("grid", 328)] {
        let after = load(key)?;
        if before.dimensions() != after.dimensions() {
            return Err("window moved or resized".into());
        }
        // A visible hover *inside* the rail proves we hit the intended
        // control. The rest must paint a hint over the adjacent pane.
        let signal = changed(&before, &after, 0, RAIL, y);
        let over = changed(&before, &after, RAIL, RIGHT, y);
        let visible = signal >= 128 && over >= 1024;
        pass &= visible;
        let file = format!("{key}-boundary.png");
        crop_imm(&after, 0, y.saturating_sub(65), RIGHT, 130)
            .to_image()
            .save(dir.join(&file))?;
        let result = json!({"control":key, "signal":signal, "over":over,
            "visible":visible, "file":file});
        println!("{result}");
        rows.push(result);
    }
    fs::write(
        dir.join("rail.json"),
        serde_json::to_vec_pretty(&json!({"hints":rows, "ring":ring, "passed":pass}))?,
    )?;
    Ok(pass)
}

fn main() -> ExitCode {
    let path = env::args_os().nth(1).expect("rail_ink CAPTURE_DIRECTORY");
    match audit(Path::new(&path)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("rail audit: {e}");
            ExitCode::FAILURE
        }
    }
}
