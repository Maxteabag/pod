use super::*;
use axum::body::{Body, Bytes};
use futures_util::{stream, StreamExt};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use std::convert::Infallible;
use std::io::Cursor;

const RED: Rgb<u8> = Rgb([220, 20, 20]);
const BLUE: Rgb<u8> = Rgb([20, 20, 220]);
const MIB: usize = 1024 * 1024;

fn encoded(image: impl Into<DynamicImage>, format: ImageFormat) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut to = Cursor::new(&mut bytes);
    image.into().write_to(&mut to, format).unwrap();
    bytes
}

pub fn png(width: u32, height: u32) -> Vec<u8> {
    let image = RgbImage::from_fn(width, height, |x, _| Rgb([(x % 256) as u8, 120, 40]));
    encoded(image, ImageFormat::Png)
}

/// The left half red, the right half blue, twice as wide as high.
fn two_halves() -> RgbImage {
    RgbImage::from_fn(80, 40, |x, _| if x < 40 { RED } else { BLUE })
}

async fn put(org: &Org, who: &Person, body: impl Into<Body>) -> Reply {
    let ask = org.ask("PUT", AVATAR, who);
    ask.header("content-type", "image/png").send(body).await
}

/// The picture of this person as another member gets it.
async fn shown(org: &Org, of: &Person, to: &Person) -> RgbImage {
    let reply = org.read(&of.avatar(), to).await;
    assert_eq!(reply.status, 200, "{}", reply.json());
    assert_eq!(reply.header("content-type"), "image/jpeg");
    let image = image::load_from_memory_with_format(&reply.body, ImageFormat::Jpeg);
    let image = image.unwrap().into_rgb8();
    assert_eq!(image.dimensions(), (512, 512));
    image
}

#[track_caller]
fn looks(image: &RgbImage, at: (u32, u32), expected: Rgb<u8>) {
    let got = image.get_pixel(at.0, at.1);
    let near = got
        .0
        .iter()
        .zip(expected.0)
        .all(|(a, b)| a.abs_diff(b) < 40);
    assert!(near, "{got:?} at {at:?}, expected {expected:?}");
}

#[tokio::test]
async fn a_picture_is_cut_square_and_made_anew() {
    let org = Org::memory();
    let alice = org.found("alice").await;
    let bob = org.join(&alice, "bob", json!({})).await;
    // Black at both ends, which the square in the middle leaves out.
    let wide = RgbImage::from_fn(96, 64, |x, _| match x {
        0..15 | 81.. => Rgb([0, 0, 0]),
        _ if x < 48 => RED,
        _ => BLUE,
    });
    for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
        // Whatever the client says it is, the bytes decide.
        let profile = put(&org, &alice, encoded(wide.clone(), format)).await;
        let profile = profile.is(200);
        let media = text(&profile["avatar_media_id"]);
        let address = format!("{}?v={}", alice.avatar(), &media[4..12]);
        assert_eq!(profile["avatar_url"], address);
        let image = shown(&org, &alice, &bob).await;
        for y in [4, 507] {
            looks(&image, (4, y), RED);
            looks(&image, (507, y), BLUE);
        }
    }
    let seen = org.read(&alice.avatar(), &bob).await;
    assert_eq!(seen.header("cache-control"), "private, max-age=86400");
    assert_eq!(seen.header("x-content-type-options"), "nosniff");
    let known = org.ask("GET", &alice.avatar(), &bob);
    let known = known.header("if-none-match", seen.header("etag"));
    let known = known.send(Body::empty()).await;
    assert_eq!((known.status, known.body.len()), (304, 0));

    let taken = org.ask("DELETE", AVATAR, &alice).send("").await.is(200);
    assert_eq!(taken["avatar_media_id"], Value::Null);
    assert_eq!(taken["avatar_url"], Value::Null);
    assert_eq!(taken["profile_revision"], 5);
    let gone = org.read(&alice.avatar(), &bob).await;
    gone.refused(404, "avatar_not_found");
    // There is nothing more to take away, so nothing has changed.
    let again = org.ask("DELETE", AVATAR, &alice).send("").await.is(200);
    assert_eq!(again["profile_revision"], 5);
}

#[tokio::test]
async fn what_shines_through_becomes_white() {
    let org = Org::memory();
    let alice = org.found("alice").await;
    let clear = RgbaImage::from_fn(64, 64, |x, _| {
        Rgba([220, 20, 20, if x < 32 { 0 } else { 255 }])
    });
    put(&org, &alice, encoded(clear, ImageFormat::Png))
        .await
        .is(200);
    let image = shown(&org, &alice, &alice).await;
    looks(&image, (100, 256), Rgb([255, 255, 255]));
    looks(&image, (400, 256), RED);
}

/// A JPEG that says how it is to be turned, and where it was taken.
fn with_exif(jpeg: &[u8], orientation: u8, place: &str) -> Vec<u8> {
    let mut tiff = b"II*\0\x08\0\0\0\x02\0".to_vec();
    tiff.extend([0x0e, 0x01, 2, 0]); // ImageDescription, text
    tiff.extend((place.len() as u32).to_le_bytes());
    tiff.extend(38u32.to_le_bytes());
    tiff.extend([0x12, 0x01, 3, 0, 1, 0, 0, 0, orientation, 0, 0, 0]);
    tiff.extend(0u32.to_le_bytes());
    assert_eq!(tiff.len(), 38);
    tiff.extend(place.as_bytes());
    let mut segment = b"Exif\0\0".to_vec();
    segment.extend(tiff);
    let mut out = jpeg[..2].to_vec();
    out.extend([0xff, 0xe1]);
    out.extend((segment.len() as u16 + 2).to_be_bytes());
    out.extend(segment);
    out.extend(&jpeg[2..]);
    out
}

fn holds(bytes: &[u8], part: &[u8]) -> bool {
    bytes.windows(part.len()).any(|window| window == part)
}

#[tokio::test]
async fn a_picture_stands_upright_and_does_not_tell_where_it_was_taken() {
    let org = Org::memory();
    let alice = org.found("alice").await;
    let jpeg = encoded(two_halves(), ImageFormat::Jpeg);
    let place = "marigold lane, 1.2345 N";
    // As it is; turned about; a quarter to the right, which puts the left side on top.
    for (orientation, red, blue) in [
        (1, (20, 256), (490, 256)),
        (3, (490, 256), (20, 256)),
        (6, (256, 20), (256, 490)),
        (8, (256, 490), (256, 20)),
    ] {
        let sent = with_exif(&jpeg, orientation, place);
        assert!(holds(&sent, place.as_bytes()));
        put(&org, &alice, sent).await.is(200);
        let kept = org.read(&alice.avatar(), &alice).await.body;
        assert!(!holds(&kept, b"Exif") && !holds(&kept, b"marigold"));
        let image = shown(&org, &alice, &alice).await;
        looks(&image, red, RED);
        looks(&image, blue, BLUE);
    }
}

/// A photo is made smaller while it is unpacked. What was on it is still where it was.
#[tokio::test]
async fn a_large_photo_is_cut_and_turned_as_a_small_picture_is() {
    let org = Org::memory();
    let alice = org.found("alice").await;
    // Black at both ends, which the square in the middle leaves out.
    let wide = RgbImage::from_fn(3200, 2100, |x, _| match x {
        0..540 | 2660.. => Rgb([0, 0, 0]),
        _ if x < 1600 => RED,
        _ => BLUE,
    });
    let photo = with_exif(&encoded(wide, ImageFormat::Jpeg), 6, "marigold lane");
    put(&org, &alice, photo).await.is(200);
    let image = shown(&org, &alice, &alice).await;
    for x in [4, 507] {
        looks(&image, (x, 4), RED);
        looks(&image, (x, 507), BLUE);
    }
}

#[tokio::test]
async fn what_is_not_a_whole_picture_is_refused() {
    let org = Org::memory();
    let alice = org.found("alice").await;
    let whole = png(300, 300);
    let webp = encoded(two_halves(), ImageFormat::WebP);
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"/>"#;
    let refused: [&[u8]; 7] = [
        b"",
        b"Ship it on Friday\n",
        svg.as_bytes(),
        b"GIF89a\x01\0\x01\0\0\0\0;",
        &whole[..whole.len() / 2],
        &whole[..30],
        &webp[..webp.len() / 2],
    ];
    for bytes in refused {
        let reply = put(&org, &alice, bytes.to_vec()).await;
        reply.refused(415, "unsupported_image");
    }
    assert_eq!(org.get(ME, &alice).await["profile_revision"], 1);
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut body = kind.to_vec();
    body.extend(data);
    let mut crc = u32::MAX;
    for byte in &body {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend(body);
    out.extend((!crc).to_be_bytes());
    out
}

/// A small file that says it is a picture of this size.
fn claims_to_be(width: u32, height: u32) -> Vec<u8> {
    let mut size = width.to_be_bytes().to_vec();
    size.extend(height.to_be_bytes());
    size.extend([8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    out.extend(chunk(b"IHDR", &size));
    out.extend(chunk(b"IDAT", &[0x78, 0x9c, 3, 0, 0, 0, 0, 1]));
    out.extend(chunk(b"IEND", &[]));
    out
}

#[tokio::test]
async fn a_picture_that_is_too_large_is_refused_before_it_is_read() {
    let org = Org::memory();
    let alice = org.found("alice").await;
    for (width, height) in [(5000, 5001), (100_000, 100_000), (u32::MAX >> 1, 2)] {
        let reply = put(&org, &alice, claims_to_be(width, height)).await;
        reply.refused(413, "image_too_large");
        // So that an app can make it smaller and need not know the limits beforehand.
        let limits = (&reply.json()["max_bytes"], &reply.json()["max_pixels"]);
        assert_eq!(limits, (&json!(5 * MIB), &json!(25_000_000)));
    }
    // Within the limit it is read, and found not to be one. Phones take them as large as the
    // second.
    for (width, height) in [(5000, 5000), (5712, 4284)] {
        let reply = put(&org, &alice, claims_to_be(width, height)).await;
        reply.refused(415, "unsupported_image");
    }

    let reply = put(&org, &alice, vec![0; 5 * MIB + 1]).await;
    reply.refused(413, "image_too_large");
    // Of a body that does not say how long it is, no more is taken in than that.
    let endless = stream::repeat(Bytes::from(vec![0; MIB])).map(Ok::<_, Infallible>);
    let reply = put(&org, &alice, Body::from_stream(endless)).await;
    reply.refused(413, "image_too_large");
}

#[tokio::test]
async fn a_picture_is_on_the_disk_for_as_long_as_somebody_uses_it() {
    let disk = Disk::new();
    let org = disk.open();
    let alice = org.found("alice").await;
    let bob = org.join(&alice, "bob", json!({})).await;
    let kept = || disk.files("media").len();
    let (one, two) = (png(40, 40), png(60, 40));

    put(&org, &alice, one.clone()).await.is(200);
    put(&org, &alice, two.clone()).await.is(200);
    assert_eq!(kept(), 1, "the one before is gone");
    put(&org, &bob, two.clone()).await.is(200);
    put(&org, &alice, one.clone()).await.is(200);
    assert_eq!(kept(), 2, "bob still has his");
    org.ask("DELETE", AVATAR, &bob).send("").await.is(200);
    assert_eq!(kept(), 1);

    // The same bytes in somebody's own artifact are theirs, and are not taken from them. Nor does
    // that artifact close the picture to the others.
    let bytes = org.read(&alice.avatar(), &alice).await.body;
    let upload = org.ask("POST", "/v1/media", &bob);
    let upload = upload.header("content-type", "image/jpeg").send(bytes);
    let media = upload.await.is(201)["media_id"].clone();
    let artifact = json!({"title":"Mine","media_id":media,"scope":"private"});
    org.post("/v1/artifacts", &bob, artifact).await.is(201);
    assert_eq!(org.read(&alice.avatar(), &alice).await.status, 200);
    org.ask("DELETE", AVATAR, &alice).send("").await.is(200);
    assert_eq!(kept(), 1);
    let path = format!("/v1/media/{}", text(&media));
    assert_eq!(org.read(&path, &bob).await.status, 200);
}

/// The session is asked again when the picture is there, for it may have come slowly.
#[tokio::test]
async fn a_picture_that_arrives_after_the_sign_out_is_not_kept() {
    let disk = Disk::new();
    let org = disk.open();
    let alice = org.found("alice").await;
    let (state, id) = (org.state.clone(), alice.device.clone());
    let slow = stream::once(async move {
        let sql = format!("UPDATE devices SET revoked = 1 WHERE id = '{id}'");
        let ended = state.db.with_conn(|conn| Ok(conn.execute(&sql, [])?));
        assert_eq!(ended.unwrap(), 1);
        Ok::<_, Infallible>(Bytes::from(png(40, 40)))
    });
    let reply = put(&org, &alice, Body::from_stream(slow)).await;
    reply.refused(401, "device_revoked");
    assert!(disk.files("media").is_empty());
}
