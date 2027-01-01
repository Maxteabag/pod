//! What the largest pictures take of the memory. A small machine has one gigabyte of it for
//! everything. It is measured of this whole process, so there is one test here.
#![cfg(target_os = "linux")]
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use people::{Org, Person, AVATAR};
use serde_json::json;
use std::io::Cursor;
use std::time::Duration;

#[path = "people/memory.rs"]
mod memory;
#[path = "people/org.rs"]
mod people;

const SIDE: u32 = 2500;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_many_large_pictures_one_is_in_the_memory_at_a_time() {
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

    for hangs_up in [false, true] {
        memory::most();
        let before = memory::most();
        if hangs_up {
            // What was begun for them goes on for a while, although nobody waits for it.
            for _ in 0..6 {
                let soon = Duration::from_millis(100);
                let _ = tokio::time::timeout(soon, put(&alice)).await;
            }
        }
        let (one, other) = tokio::join!(put(&alice), put(&bob));
        one.is(200);
        other.is(200);
        let taken = memory::most() - before;
        assert!(
            taken < unpacked * 3 / 2,
            "{taken} bytes for {unpacked}, where somebody hangs up: {hangs_up}"
        );
    }
}
