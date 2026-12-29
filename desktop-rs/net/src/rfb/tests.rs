use super::*;
use std::io::Write;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role};

const RED: Rgb = [200, 10, 20];
const BLUE: Rgb = [1, 2, 250];

fn screen(width: usize, height: usize) -> Mutex<Screen> {
    Mutex::new(Screen::new(width, height).unwrap())
}

fn at(screen: &Mutex<Screen>, x: usize, y: usize) -> Rgb {
    let screen = lock(screen);
    rgb(&screen.rgba[(y * screen.width + x) * 4..])
}

fn whole(width: usize, height: usize) -> Area {
    Area { x: 0, y: 0, width, height }
}

/// One rectangle as the browser's screen sends it.
fn sent(area: Area, encoding: i32, body: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for side in [area.x, area.y, area.width, area.height] {
        bytes.extend((side as u16).to_be_bytes());
    }
    bytes.extend(encoding.to_be_bytes());
    bytes.extend(body);
    bytes
}

async fn drawn(on: &Mutex<Screen>, zlib: &mut Decompress, bytes: Vec<u8>) -> Result<(), Ended> {
    // In small frames: their borders mean nothing.
    let frames: Vec<_> = bytes.chunks(5).map(|piece| Ok(Message::Binary(Bytes::copy_from_slice(piece)))).collect();
    rectangle(&mut Incoming::new(futures_util::stream::iter(frames)), on, zlib).await
}

struct Zlib(flate2::write::ZlibEncoder<Vec<u8>>);

impl Zlib {
    fn new() -> Self {
        Self(flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default()))
    }

    fn packed(&mut self, plain: &[u8]) -> Vec<u8> {
        self.0.write_all(plain).unwrap();
        self.0.flush().unwrap();
        let packed = std::mem::take(self.0.get_mut());
        [&(packed.len() as u32).to_be_bytes()[..], &packed].concat()
    }
}

#[tokio::test]
async fn raw_and_copied_rectangles_land_where_they_belong() {
    let (on, mut zlib) = (screen(4, 3), Decompress::new(true));
    let area = Area { x: 1, y: 0, width: 2, height: 2 };
    let pixels = [RED, BLUE, BLUE, RED].map(|[r, g, b]| [r, g, b, 0]).concat();
    drawn(&on, &mut zlib, sent(area, RAW, &pixels)).await.unwrap();
    assert_eq!([at(&on, 1, 0), at(&on, 2, 0), at(&on, 1, 1), at(&on, 2, 1)], [RED, BLUE, BLUE, RED]);
    assert_eq!(at(&on, 0, 0), [0, 0, 0]);
    // One row down, over itself.
    let down = Area { x: 1, y: 1, width: 2, height: 2 };
    drawn(&on, &mut zlib, sent(down, COPY_RECT, &[0, 1, 0, 0])).await.unwrap();
    assert_eq!([at(&on, 1, 1), at(&on, 2, 1), at(&on, 1, 2), at(&on, 2, 2)], [RED, BLUE, BLUE, RED]);
    assert!(lock(&on).rgba.chunks(4).all(|pixel| pixel[3] == 255));
}

#[tokio::test]
async fn hextile_keeps_its_colours_from_tile_to_tile() {
    let (on, mut zlib) = (screen(20, 16), Decompress::new(true));
    let four = |[r, g, b]: Rgb| [r, g, b, 0];
    let mut body = vec![2 | 4 | 8];
    body.extend(four(RED));
    body.extend(four(BLUE));
    // One part of 2 by 3 at (4, 5).
    body.extend([1, 0x45, 0x12]);
    // The narrow last tile: the same background, and a part of its own colour.
    body.extend([8 | 16, 1]);
    body.extend(four([9, 9, 9]));
    body.extend([0x00, 0x00]);
    drawn(&on, &mut zlib, sent(whole(20, 16), HEXTILE, &body)).await.unwrap();
    assert_eq!([at(&on, 0, 0), at(&on, 4, 5), at(&on, 5, 7), at(&on, 6, 5)], [RED, BLUE, BLUE, RED]);
    assert_eq!([at(&on, 16, 0), at(&on, 17, 0)], [[9, 9, 9], RED]);
    let outside = [2 | 8 | 16, 1, 1, 1, 0, 1, 2, 2, 2, 0, 0xff, 0xff];
    let narrow = Area { x: 0, y: 0, width: 4, height: 4 };
    assert!(drawn(&on, &mut zlib, sent(narrow, HEXTILE, &outside)).await.is_err());
}

#[tokio::test]
async fn zrle_reads_every_kind_of_tile_over_one_stream() {
    let (on, mut zlib, mut packer) = (screen(70, 2), Decompress::new(true), Zlib::new());
    // The first tile has one colour, the second (6 by 2) a palette of two.
    let plain = [&[1][..], &RED, &[2], &RED, &BLUE, &[0b0101_0100, 0b1010_1000]].concat();
    drawn(&on, &mut zlib, sent(whole(70, 2), ZRLE, &packer.packed(&plain))).await.unwrap();
    assert_eq!([at(&on, 63, 1), at(&on, 64, 0), at(&on, 65, 0), at(&on, 64, 1)], [RED, RED, BLUE, BLUE]);

    let small = whole(4, 2);
    let raw = [&[0][..], &[RED, BLUE, RED, BLUE, BLUE, BLUE, BLUE, RED].concat()].concat();
    drawn(&on, &mut zlib, sent(small, ZRLE, &packer.packed(&raw))).await.unwrap();
    assert_eq!([at(&on, 0, 0), at(&on, 1, 0), at(&on, 3, 1)], [RED, BLUE, RED]);

    let runs = [&[128][..], &BLUE, &[4], &RED, &[2]].concat();
    drawn(&on, &mut zlib, sent(small, ZRLE, &packer.packed(&runs))).await.unwrap();
    assert_eq!([at(&on, 3, 0), at(&on, 0, 1), at(&on, 1, 1)], [BLUE, BLUE, RED]);

    let palette_runs = [&[130][..], &RED, &BLUE, &[128, 5, 1, 0]].concat();
    drawn(&on, &mut zlib, sent(small, ZRLE, &packer.packed(&palette_runs))).await.unwrap();
    assert_eq!([at(&on, 1, 1), at(&on, 2, 1), at(&on, 3, 1)], [RED, BLUE, RED]);

    // A run beyond its tile, and a colour the palette does not have.
    let long = [&[128][..], &BLUE, &[8]].concat();
    assert!(drawn(&on, &mut zlib, sent(small, ZRLE, &packer.packed(&long))).await.is_err());
    let missing = [&[3][..], &RED, &BLUE, &RED, &[0xff, 0xff]].concat();
    assert!(drawn(&on, &mut zlib, sent(small, ZRLE, &packer.packed(&missing))).await.is_err());
}

#[tokio::test]
async fn a_whole_screen_of_zrle_is_read_and_a_bomb_is_not() {
    let (on, mut zlib, mut packer) = (screen(1280, 800), Decompress::new(true), Zlib::new());
    let mut plain = Vec::new();
    for tile in tiles(whole(1280, 800), TILE) {
        plain.push(0);
        for y in tile.y..tile.y + tile.height {
            for x in tile.x..tile.x + tile.width {
                plain.extend([x as u8, y as u8, (x * y) as u8]);
            }
        }
    }
    drawn(&on, &mut zlib, sent(whole(1280, 800), ZRLE, &packer.packed(&plain))).await.unwrap();
    for (x, y) in [(0, 0), (77, 300), (1279, 799)] {
        assert_eq!(at(&on, x, y), [x as u8, y as u8, (x * y) as u8]);
    }
    let bomb = vec![1; 8 * 1024 * 1024];
    assert_eq!(drawn(&on, &mut zlib, sent(whole(8, 8), ZRLE, &packer.packed(&bomb))).await, Err(unreadable("picture length")));
}

#[tokio::test]
async fn nothing_outside_the_screen_is_drawn_and_a_new_size_starts_black() {
    let (on, mut zlib) = (screen(4, 4), Decompress::new(true));
    let beyond = Area { x: 3, y: 0, width: 2, height: 1 };
    for encoding in [RAW, COPY_RECT, HEXTILE, ZRLE] {
        assert!(drawn(&on, &mut zlib, sent(beyond, encoding, &[0; 16])).await.is_err());
    }
    assert!(drawn(&on, &mut zlib, sent(whole(2, 2), COPY_RECT, &[0, 3, 0, 3])).await.is_err());
    assert!(drawn(&on, &mut zlib, sent(whole(65535, 65535), DESKTOP_SIZE, &[])).await.is_err());
    drawn(&on, &mut zlib, sent(whole(6, 2), DESKTOP_SIZE, &[])).await.unwrap();
    assert_eq!(*lock(&on), Screen::new(6, 2).unwrap());
}

#[test]
fn a_key_let_go_is_the_one_that_was_pressed() {
    let mut keys = Keys::default();
    let key = |down, symbol| Some(Input::Key { down, symbol });
    assert_eq!(keys.pressed("\u{10}", Some(0xffe1)), key(true, 0xffe1));
    assert_eq!(keys.pressed("Å", None), key(true, 0xc5));
    assert_eq!(keys.released("\u{10}"), key(false, 0xffe1));
    assert_eq!(keys.released("å"), key(false, 0xc5));
    assert_eq!(keys.released("å"), None);
    assert_eq!(keys.pressed("€", None), key(true, 0x0100_20ac));
    // A key with no meaning here is not sent as a stray character.
    assert_eq!(keys.pressed("\u{f704}", None), None);
    assert_eq!(keys.all_released(), [Input::Key { down: false, symbol: 0x0100_20ac }]);
    assert_eq!(keys.all_released(), []);
}

/// The other end of a view, played by the test.
struct Browser(Incoming<WebSocketStream<tokio::io::DuplexStream>>);

impl Browser {
    async fn say(&mut self, bytes: &[u8]) {
        self.0.frames.send(Message::Binary(Bytes::copy_from_slice(bytes))).await.unwrap();
    }

    async fn greeted(&mut self) {
        self.say(b"RFB 003.008\n").await;
        assert_eq!(self.0.take(12).await.unwrap(), b"RFB 003.008\n");
        self.say(&[2, 2, 1]).await;
        assert_eq!(self.0.take(1).await.unwrap(), [1]);
        self.say(&[0, 0, 0, 0]).await;
        assert_eq!(self.0.take(1).await.unwrap(), [1], "others may look too");
        let mut hello = vec![0, 2, 0, 1];
        hello.extend([0; 16]);
        hello.extend([0, 0, 0, 3]);
        hello.extend(b"web");
        self.say(&hello).await;
        assert_eq!(self.0.take(20).await.unwrap()[..8], [0, 0, 0, 0, 32, 24, 0, 1]);
        assert_eq!(self.0.take(24).await.unwrap()[..4], [2, 0, 0, 5]);
        assert_eq!(self.0.take(10).await.unwrap(), [3, 0, 0, 0, 0, 0, 0, 2, 0, 1]);
    }
}

async fn pair() -> (Terminal, Browser) {
    let (near, far) = tokio::io::duplex(1 << 16);
    let near: Box<dyn crate::terminal::Io> = Box::new(near);
    let view = WebSocketStream::from_raw_socket(near, Role::Client, None).await;
    let browser = WebSocketStream::from_raw_socket(far, Role::Server, None).await;
    (view, Browser(Incoming::new(browser)))
}

#[tokio::test]
async fn a_view_shows_updates_carries_input_and_ends_with_the_handoff() {
    let (socket, mut browser) = pair().await;
    let (input, inputs) = unbounded_channel();
    let on = Mutex::new(Screen::default());
    let drawn = std::sync::atomic::AtomicUsize::new(0);
    let view = watch(socket, inputs, &on, || {
        drawn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    let played = async {
        browser.greeted().await;
        // A bell and a clipboard change nothing.
        browser.say(&[2, 3, 0, 0, 0, 0, 0, 0, 1, b'x']).await;
        let update = [&[0, 0, 0, 1][..], &sent(whole(2, 1), RAW, &[9, 8, 7, 0, 6, 5, 4, 0])].concat();
        browser.say(&update).await;
        assert_eq!(browser.0.take(10).await.unwrap()[..2], [3, 1], "asks for what changes");
        assert_eq!([at(&on, 0, 0), at(&on, 1, 0)], [[9, 8, 7], [6, 5, 4]]);
        input.send(Input::Pointer { x: 300, y: 2, buttons: 1 }).unwrap();
        input.send(Input::Key { down: true, symbol: 0xff0d }).unwrap();
        assert_eq!(browser.0.take(6).await.unwrap(), [5, 1, 1, 44, 0, 2]);
        assert_eq!(browser.0.take(8).await.unwrap(), [4, 1, 0, 0, 0, 0, 0xff, 0x0d]);
        browser.0.frames.close(Some(CloseFrame { code: CloseCode::Normal, reason: "".into() })).await.unwrap();
    };
    let (ended, ()) = tokio::join!(view, played);
    assert_eq!(ended, Ended::Closed);
    assert_eq!(drawn.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn closing_the_window_closes_the_view_and_a_password_is_said() {
    let (socket, mut browser) = pair().await;
    let (input, inputs) = unbounded_channel();
    let on = Mutex::new(Screen::default());
    let played = async {
        browser.greeted().await;
        drop(input);
        assert_eq!(browser.0.take(1).await, Err(Ended::Closed));
    };
    assert_eq!(tokio::join!(watch(socket, inputs, &on, || {}), played).0, Ended::Closed);

    let (socket, mut browser) = pair().await;
    let (_input, inputs) = unbounded_channel();
    let played = async {
        browser.say(b"RFB 003.008\n").await;
        browser.say(&[1, 2]).await;
    };
    let (ended, ()) = tokio::join!(watch(socket, inputs, &on, || {}), played);
    assert!(matches!(ended, Ended::Lost(why) if why.contains("password")));
}

#[tokio::test]
async fn a_browser_that_has_closed_is_not_called_a_lost_connection() {
    let (socket, mut browser) = pair().await;
    let (_input, inputs) = unbounded_channel();
    let on = Mutex::new(Screen::default());
    let gone = CloseFrame { code: CloseCode::from(BROWSER_GONE), reason: "words for a log".into() };
    browser.0.frames.close(Some(gone)).await.unwrap();
    let ended = watch(socket, inputs, &on, || {}).await;
    assert!(matches!(ended, Ended::Lost(why) if why.starts_with("The agent's browser has closed.")));
}
