//! What the largest pictures take of the memory. A small machine has one gigabyte of it for
//! everything. It is measured of this whole process, so there is one test here.
#![cfg(target_os = "linux")]
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use people::{Org, Person, AVATAR};
use serde_json::json;
use std::io::Cursor;

#[path = "people/org.rs"]
mod people;

const SIDE: u32 = 2500;

/// The most that the process had of it since this was asked last, in bytes.
fn most_memory() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let most = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
    let most = most.unwrap().trim().trim_end_matches(" kB");
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    most.parse::<usize>().unwrap() * 1024
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_large_pictures_at_once_take_no_more_memory_than_one_of_them() {
    let org = Org::memory();
    let alice = org.found("alice").await;
    let bob = org.join(&alice, "bob", json!({})).await;
    // Two bytes for each of four channels, as large as a picture of this size can be.
    let image = RgbaImage::from_pixel(SIDE, SIDE, Rgba([20, 20, 220, 200]));
    let image = DynamicImage::ImageRgba16(DynamicImage::from(image).into_rgba16());
    let unpacked = image.as_bytes().len();
    let mut file = Vec::new();
    let mut to = Cursor::new(&mut file);
    image.write_to(&mut to, ImageFormat::Png).unwrap();
    drop(image);
    let put = |who: &Person| {
        let ask = org.ask("PUT", AVATAR, who);
        ask.header("content-type", "image/png").send(file.clone())
    };

    most_memory();
    let before = most_memory();
    let (one, other) = tokio::join!(put(&alice), put(&bob));
    one.is(200);
    other.is(200);
    let taken = most_memory() - before;
    assert!(taken < unpacked * 3 / 2, "{taken} bytes for {unpacked}");
}
