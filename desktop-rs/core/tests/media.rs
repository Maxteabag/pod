use std::collections::HashMap;

use clarp_core::media::{
    NoPicture, PORTRAIT_SOURCE_MAX, avatar_url, device_side, is_sized_portrait, media_asset_id, mime, pair_portrait, portrait_cache_path, profile_picture, resolve_media_markdown,
    ring_mask, round_portrait, sized_portrait_path, spinner_mask, square_portrait,
};

#[test]
fn portraits_come_from_the_agent_or_the_bundled_set() {
    assert_eq!(avatar_url("/media/x.png", "Rachel"), "/media/x.png");
    assert_eq!(avatar_url("", "Rachel"), "/static/avatars/rachel.png");
    assert_eq!(avatar_url("", "Nobody"), "");
    let robot = "/static/avatars/robots/claude/claude-01-1.jpg?v=0123456789abcdef";
    assert_eq!(avatar_url(robot, "Rachel"), robot, "the robot a new agent starts with, as the Host says it");
    assert_eq!(mime("Image/PNG; charset=binary"), "image/png");
}

#[test]
fn every_robot_the_host_ships_is_a_portrait() {
    let robots = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../static/avatars/robots");
    for tool in ["claude", "codex", "grok", "gemini", "opencode", "deepseek", "muse"] {
        let mut read = 0;
        for file in std::fs::read_dir(robots.join(tool)).unwrap().map(|entry| entry.unwrap().path()) {
            let bytes = std::fs::read(&file).unwrap();
            let square = square_portrait(&bytes).unwrap_or_else(|| panic!("{}", file.display()));
            assert_eq!(image::load_from_memory(&square).unwrap().width(), 512, "{}", file.display());
            read += 1;
        }
        assert!(read > 0, "no robot for {tool}");
    }
}

#[test]
fn portrait_replacement_leaves_open_readers_on_the_complete_old_png() {
    use clarp_core::media::cache_portrait;
    use std::io::Read;

    let dir = std::env::temp_dir().join(format!("portrait-cache-{}", uuid::Uuid::new_v4()));
    let path = portrait_cache_path(&dir, "fixture/portrait");
    let red = png(&image::RgbaImage::from_pixel(12, 12, image::Rgba([255, 0, 0, 255])));
    let blue = png(&image::RgbaImage::from_pixel(20, 20, image::Rgba([0, 0, 255, 255])));
    cache_portrait(&path, &red).unwrap();
    let mut reader = std::fs::File::open(&path).unwrap();
    cache_portrait(&path, &blue).unwrap();
    let mut first = Vec::new();
    reader.read_to_end(&mut first).unwrap();
    assert_eq!(first, red);
    assert_eq!(std::fs::read(&path).unwrap(), blue);
    let parent = path.parent().unwrap();
    let occupied = parent.join("occupied");
    std::fs::create_dir(&occupied).unwrap();
    assert!(cache_portrait(&occupied, &red).is_err());
    assert_eq!(std::fs::read_dir(parent).unwrap().count(), 2, "temporary file leaked");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn media_links_resolve_to_cached_files() {
    let sources = HashMap::from([("a1".to_string(), "file:///cache/a1".to_string())]);
    let clarp_md = "![x](clarp-media://asset/a1) and ![y](clarp-media://asset/zz)";
    let pod_md = "![x](pod-media://asset/a1) and ![y](pod-media://asset/zz)";
    assert_eq!(resolve_media_markdown(clarp_md, &sources), "![x](file:///cache/a1) and ![y](clarp-media://asset/zz)");
    assert_eq!(resolve_media_markdown(pod_md, &sources), "![x](file:///cache/a1) and ![y](pod-media://asset/zz)");
    assert_eq!(
        resolve_media_markdown("![a](clarp-media://asset/a1) ![b](pod-media://asset/a1)", &sources),
        "![a](file:///cache/a1) ![b](file:///cache/a1)"
    );
    assert_eq!(media_asset_id("clarp-media://asset/img-chart_1"), Some("img-chart_1"));
    assert_eq!(media_asset_id("pod-media://asset/img-chart_1"), Some("img-chart_1"));
    assert_eq!(media_asset_id("pod-media://asset/"), None);
    assert_eq!(media_asset_id("pod-media://asset/../etc"), None);
    assert_eq!(media_asset_id("other-media://asset/a1"), None);
}

fn png(image: &image::RgbaImage) -> Vec<u8> {
    let mut png = Vec::new();
    image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    png
}

/// Alpha values strictly between transparent and opaque.
fn soft(image: &image::RgbaImage) -> usize {
    image.pixels().filter(|p| (1..255).contains(&p[3])).count()
}

#[test]
fn the_cached_source_is_the_hosts_portrait_cropped_square_at_full_resolution() {
    let source = image::RgbaImage::from_pixel(600, 400, image::Rgba([200, 10, 10, 255]));
    let square = image::load_from_memory(&square_portrait(&png(&source)).expect("square")).unwrap().to_rgba8();
    assert_eq!(square.dimensions(), (400, 400), "the centred square, not scaled down");
    assert_eq!(square.get_pixel(0, 0)[3], 255, "not rounded: the UI rounds at the size it draws");
    // A huge image is kept at a bounded size.
    let huge = image::RgbaImage::from_pixel(3000, 2000, image::Rgba([0, 0, 0, 255]));
    let square = image::load_from_memory(&square_portrait(&png(&huge)).unwrap()).unwrap();
    assert_eq!((square.width(), square.height()), (PORTRAIT_SOURCE_MAX, PORTRAIT_SOURCE_MAX));
    assert_eq!(square_portrait(b"not an image"), None);
    // Formats are named from their magic bytes; JPEG and BMP must decode.
    let rgb = image::RgbImage::from_pixel(400, 240, image::Rgb([255, 0, 0]));
    for format in [image::ImageFormat::Jpeg, image::ImageFormat::Bmp] {
        let mut encoded = Vec::new();
        rgb.write_to(&mut std::io::Cursor::new(&mut encoded), format).unwrap();
        let square = image::load_from_memory(&square_portrait(&encoded).unwrap_or_else(|| panic!("{format:?} portrait"))).unwrap();
        assert_eq!((square.width(), square.height()), (240, 240), "{format:?}");
    }
}

/// A photo as a phone takes it: lying on its side, with a note of how it was
/// held and of the place.
fn photo(width: u32, height: u32, orientation: u8) -> Vec<u8> {
    let half = image::RgbImage::from_fn(width, height, |x, _| if x < width / 2 { image::Rgb([220, 20, 20]) } else { image::Rgb([20, 20, 220]) });
    let mut jpeg = Vec::new();
    half.write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg).unwrap();
    let mut note = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
    note.extend([orientation, 0, 0, 0, 0, 0, 0]);
    note.extend(b"taken at home");
    let length = u16::try_from(note.len() + 2).unwrap().to_be_bytes();
    [&jpeg[..2], b"\xff\xe1", &length, &note, &jpeg[2..]].concat()
}

#[test]
fn a_photo_for_a_profile_is_an_upright_square_and_tells_no_place() {
    let taken = photo(600, 400, 6);
    let (kind, made) = profile_picture(&taken).unwrap();
    assert_eq!(kind, "image/jpeg");
    let square = image::load_from_memory(&made).unwrap().to_rgb8();
    assert_eq!(square.dimensions(), (400, 400));
    let (top, bottom) = (square.get_pixel(200, 20), square.get_pixel(200, 380));
    assert!(top[0] > 150 && top[2] < 100, "it was held upright: {top:?}");
    assert!(bottom[2] > 150 && bottom[0] < 100, "{bottom:?}");
    let has = |bytes: &[u8]| bytes.windows(13).any(|part| part == b"taken at home");
    assert!(has(&taken) && !has(&made));

    let (_, small) = profile_picture(&photo(1300, 1100, 1)).unwrap();
    let small = image::load_from_memory(&small).unwrap();
    assert_eq!((small.width(), small.height()), (1024, 1024));
}

#[test]
fn a_picture_with_holes_keeps_them_and_what_is_no_picture_is_refused() {
    let clear = image::RgbaImage::from_pixel(60, 40, image::Rgba([10, 120, 200, 0]));
    let (kind, made) = profile_picture(&png(&clear)).unwrap();
    assert_eq!(kind, "image/png");
    assert_eq!(image::load_from_memory(&made).unwrap().to_rgba8().get_pixel(5, 5)[3], 0);
    assert_eq!(profile_picture(b"notes about bob"), Err(NoPicture::Unreadable));
    assert_eq!(profile_picture(b"\xff\xd8\xff broken"), Err(NoPicture::Unreadable));
    // A small file can claim to fill the memory.
    assert_eq!(profile_picture(&claims_to_be(65_536, 65_536)), Err(NoPicture::TooLarge));
}

/// 48 megapixels are made smaller here, so nobody hears of a limit.
#[test]
fn a_photo_is_not_too_large_as_phones_take_them() {
    assert_eq!(profile_picture(&claims_to_be(8_064, 6_048)), Err(NoPicture::Unreadable), "nothing is wrong but that it has no points");
}

/// A picture of a few bytes, whose beginning names this size.
fn claims_to_be(width: u32, height: u32) -> Vec<u8> {
    let mut file = png(&image::RgbaImage::from_pixel(60, 40, image::Rgba([10, 120, 200, 0])));
    file[16..20].copy_from_slice(&width.to_be_bytes());
    file[20..24].copy_from_slice(&height.to_be_bytes());
    let checksum = crc(&file[12..29]);
    file[29..33].copy_from_slice(&checksum.to_be_bytes());
    file
}

fn crc(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, byte| (0..8).fold(crc ^ u32::from(*byte), |crc, _| (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1))))
}

#[test]
fn a_portrait_is_rounded_at_the_device_size_it_is_drawn_with_soft_edges() {
    let source = image::RgbaImage::from_pixel(512, 512, image::Rgba([200, 10, 10, 255]));
    for side in [18, 32, 44, 51, 78] {
        let portrait = round_portrait(&source, side);
        assert_eq!(portrait.dimensions(), (side, side), "exactly the device size");
        let middle = side / 2;
        assert_eq!(portrait.get_pixel(middle, middle)[3], 255, "opaque centre at {side}");
        assert_eq!(portrait.get_pixel(middle, middle)[0], 200);
        assert_eq!(portrait.get_pixel(0, 0)[3], 0, "transparent corner at {side}");
        // The circle's edge has sub-pixel coverage, not 0 or 255 only:
        // about one soft pixel per edge pixel, all the way round.
        let soft = soft(&portrait);
        assert!(soft as f32 >= side as f32 * 2.0, "{soft} soft edge pixels at {side}");
        // And it is a circle: symmetric, the edge where it should be.
        for y in 0..side {
            for x in 0..side {
                assert_eq!(portrait.get_pixel(x, y)[3], portrait.get_pixel(side - 1 - x, y)[3], "mirrored at {side}: {x},{y}");
                assert_eq!(portrait.get_pixel(x, y)[3], portrait.get_pixel(y, x)[3], "transposed at {side}: {x},{y}");
            }
        }
    }
}

#[test]
fn a_large_portrait_is_downscaled_without_aliasing() {
    // One-pixel stripes: a naive (nearest) downscale keeps whole stripes
    // and comes out black or white; a proper filter averages them grey.
    let stripes = image::RgbaImage::from_fn(2048, 2048, |x, _| if x % 2 == 0 { image::Rgba([0, 0, 0, 255]) } else { image::Rgba([255, 255, 255, 255]) });
    let portrait = round_portrait(&stripes, 40);
    for x in 12..28 {
        let grey = portrait.get_pixel(x, 20)[0];
        assert!((100..=155).contains(&grey), "pixel {x} is {grey}, not an average of the stripes");
    }
    // Detail survives a downscale: a sharp half-black, half-white source
    // keeps a sharp step (one or two pixels), not a blurry ramp.
    let halves = image::RgbaImage::from_fn(512, 512, |x, _| if x < 256 { image::Rgba([0, 0, 0, 255]) } else { image::Rgba([255, 255, 255, 255]) });
    let portrait = round_portrait(&halves, 40);
    let ramp = (0..40).filter(|x| (20..235).contains(&portrait.get_pixel(*x, 20)[0])).count();
    assert!(ramp <= 2, "{ramp} pixels between black and white");
}

#[test]
fn a_pair_rooms_portrait_is_one_circle_with_each_agent_on_a_side() {
    let left = image::RgbaImage::from_pixel(300, 300, image::Rgba([255, 0, 0, 255]));
    let right = image::RgbaImage::from_pixel(64, 64, image::Rgba([0, 0, 255, 255]));
    let pair = pair_portrait(&left, &right, 44);
    assert_eq!(pair.dimensions(), (44, 44));
    assert_eq!(pair.get_pixel(10, 22).0, [255, 0, 0, 255]);
    assert_eq!(pair.get_pixel(34, 22).0, [0, 0, 255, 255]);
    assert_eq!(pair.get_pixel(0, 0)[3], 0);
    assert!(soft(&pair) >= 88, "soft edges");
}

#[test]
fn a_ring_is_a_soft_outline_with_a_clear_middle() {
    for (side, stroke) in [(44, 1.0), (50, 2.0), (75, 3.0), (18, 1.15)] {
        let ring = ring_mask(side, stroke);
        assert_eq!(ring.dimensions(), (side, side));
        assert_eq!(ring.get_pixel(side / 2, side / 2)[3], 0, "clear middle");
        assert_eq!(ring.get_pixel(0, 0)[3], 0, "clear corner");
        assert!(ring.pixels().all(|p| p[0] == 255 && p[1] == 255 && p[2] == 255), "white, for the theme to colour");
        assert!(ring.pixels().any(|p| p[3] > 200), "a visible line at {side}");
        assert!(soft(&ring) as f32 >= side as f32 * 2.0, "soft both sides at {side}");
    }
}

#[test]
fn sized_portraits_are_cached_per_device_size() {
    assert_eq!(device_side(44.0, 1.0), 44);
    assert_eq!(device_side(44.0, 1.15), 51);
    assert_eq!(device_side(32.0, 2.0), 64);
    let cache = std::path::Path::new("/cache");
    let source = portrait_cache_path(cache, "http://host/static/avatars/rachel.png");
    let other = portrait_cache_path(cache, "http://host/static/avatars/mike.png");
    assert_ne!(source, other);
    // The key holds the size and the scale it is drawn at (as device pixels).
    let keys = [
        sized_portrait_path(&[&source], device_side(44.0, 1.0)),
        sized_portrait_path(&[&source], device_side(44.0, 1.15)),
        sized_portrait_path(&[&source], device_side(32.0, 1.15)),
        sized_portrait_path(&[&source, &other], device_side(44.0, 1.0)),
        sized_portrait_path(&[&other, &source], device_side(44.0, 1.0)),
    ];
    for (i, a) in keys.iter().enumerate() {
        assert_eq!(a.parent(), source.parent(), "beside its source");
        for b in &keys[i + 1..] {
            assert_ne!(a, b);
        }
    }
    assert!(is_sized_portrait(&keys[0]) && !is_sized_portrait(&source));
}

#[test]
fn spinner_mask_renders_rotating_antialiased_arc_frames() {
    let frame0 = spinner_mask(21, 0, 10);
    let frame5 = spinner_mask(21, 5, 10);
    assert_eq!(frame0.dimensions(), (21, 21));
    assert!(frame0.pixels().all(|p| p[0] == 255 && p[1] == 255 && p[2] == 255), "pure white alpha mask");
    assert!(frame0.pixels().any(|p| p[3] >= 200), "arc head is opaque");
    assert_eq!(frame0.get_pixel(10, 10)[3], 0, "centre stays clear");
    assert_ne!(frame0.as_raw(), frame5.as_raw(), "different steps rotate the arc");
    assert_eq!(frame0.as_raw(), spinner_mask(21, 10, 10).as_raw(), "steps wrap cleanly");
}

#[test]
fn portrait_and_ring_share_the_theme_silhouette_at_each_device_size() {
    use beauty_compiler::grammar::Avatar;
    use clarp_core::media::{shaped_pair, shaped_portrait, shaped_ring};
    let source = image::RgbaImage::from_pixel(64, 64, image::Rgba([128, 120, 255, 255]));
    for side in [24, 45, 88] {
        let mut areas = Vec::new();
        for shape in [Avatar::Round, Avatar::Soft, Avatar::Tile] {
            let pixels = shaped_portrait(&source, side, shape);
            let pair = shaped_pair(&source, &source, side, shape);
            let ring = shaped_ring(side, 2., shape);
            assert_eq!(pair, pixels);
            assert_eq!(ring.get_pixel(side/2, side/2)[3], 0);
            assert!(ring.pixels().zip(pixels.pixels()).all(|(edge, fill)| edge[3] <= fill[3]));
            areas.push(pixels.pixels().map(|p| u32::from(p[3])).sum::<u32>());
        }
        assert!(areas[0] < areas[1] && areas[1] < areas[2]);
    }
}
