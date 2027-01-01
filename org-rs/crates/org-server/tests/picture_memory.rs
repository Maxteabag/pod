//! What the largest pictures take of the memory. A small machine has one gigabyte of it for
//! everything. It is measured of this whole process, so there is one test here.
#![cfg(target_os = "linux")]
use axum::body::Bytes;
use futures_util::future::join_all;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use people::{Org, Person, AVATAR};
use serde_json::json;
use std::io::Cursor;
use std::thread::sleep;
use std::time::Duration;
use tokio::task::spawn_blocking;

#[path = "people/memory.rs"]
mod memory;
#[path = "people/org.rs"]
mod people;

const SIDE: u32 = 2500;
const MIB: usize = 1024 * 1024;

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

    // A busy server has many threads, and each of them can keep what it once had.
    tokio::spawn(async {
        loop {
            let short = || sleep(Duration::from_millis(50));
            join_all((0..64).map(|_| spawn_blocking(short))).await;
        }
    });

    // Ever so many wait for their turn, each with a file as large as it may be.
    let mut small = Vec::new();
    let image = RgbaImage::from_pixel(64, 64, Rgba([20, 20, 220, 200]));
    image
        .write_to(&mut Cursor::new(&mut small), ImageFormat::Png)
        .unwrap();
    small.resize(5 * MIB, 0);
    let small = Bytes::from(small);
    memory::most();
    let before = memory::most();
    let wait = (0..40).map(|_| {
        let ask = org.ask("PUT", AVATAR, &alice);
        ask.header("content-type", "image/png").send(small.clone())
    });
    let large = put(&bob);
    let (one, others) = tokio::join!(large, join_all(wait));
    one.is(200);
    for other in others {
        other.is(200);
    }
    let taken = memory::most() - before;
    assert!(taken < unpacked * 3 / 2, "{taken} bytes while 40 wait");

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
