//! A browser an agent handed over, seen and worked through its Host:
//! `GET /browser-handoffs/<id>/ws`, whose binary frames carry the RFB
//! protocol (version 3.8, RFC 6143) as it is spoken by the browser's screen.
//! Frame borders mean nothing: the bytes are one stream in each direction.
//!
//! The picture arrives as rectangles in one of four encodings (Raw,
//! CopyRect, Hextile, ZRLE), always as red, green, blue and a spare byte, so
//! that decoding ZRLE and Hextile only moves bytes. Nothing the other end
//! sends is trusted: a rectangle outside the screen, or a length beyond what
//! a screen can need, ends the view with a sentence.

use std::collections::BTreeMap;
use std::sync::Mutex;

use clarp_core::tr;
use flate2::{Decompress, FlushDecompress, Status};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio_tungstenite::tungstenite::protocol::Message;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Bytes, Error};

use crate::terminal::{Terminal, open_url, socket_url};

// i18n-screen: live browser

const RAW: i32 = 0;
const COPY_RECT: i32 = 1;
const HEXTILE: i32 = 5;
const ZRLE: i32 = 16;
/// Not a picture: the screen has a new size.
const DESKTOP_SIZE: i32 = -223;

/// The largest screen shown, in pixels: four bytes each are held.
const LARGEST_SCREEN: usize = 32 * 1024 * 1024;
/// Words the other end sends that are read and dropped (its name, its
/// clipboard, why it refused).
const LONGEST_WORDS: usize = 1024 * 1024;

const TILE: usize = 64;

/// The Host closes with this when the browser itself is gone, while it is
/// still handed over: its agent can bring it back.
const BROWSER_GONE: u16 = 4502;

/// The browser's screen as last drawn: `rgba` has four bytes a pixel, the
/// fourth always 255.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Screen {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// What the user does in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// The pointer at a pixel of the screen, with the buttons held: bit 0 is
    /// the left, 1 the middle, 2 the right; a step of the wheel presses and
    /// lets go of bit 3 (up), 4 (down), 5 (left) or 6 (right).
    Pointer { x: u16, y: u16, buttons: u8 },
    /// A key pressed or let go, as an X keysym.
    Key { down: bool, symbol: u32 },
}

/// How a view ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// The Host closed it: the handoff is over.
    Closed,
    /// It broke, with the sentence that says how.
    Lost(String),
}

type Rgb = [u8; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Area {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

impl Screen {
    fn new(width: usize, height: usize) -> Result<Self, Ended> {
        if width == 0 || height == 0 || width * height > LARGEST_SCREEN {
            return Err(unreadable("screen size"));
        }
        Ok(Self { width, height, rgba: [0, 0, 0, 255].repeat(width * height) })
    }

    fn holds(&self, area: Area) -> bool {
        area.x + area.width <= self.width && area.y + area.height <= self.height
    }

    /// Paints `area` (inside the screen) from its pixels in reading order.
    fn paint(&mut self, area: Area, mut pixels: impl Iterator<Item = Rgb>) {
        for row in area.y..area.y + area.height {
            let start = (row * self.width + area.x) * 4;
            for spot in self.rgba[start..start + area.width * 4].as_chunks_mut::<4>().0 {
                if let Some(rgb) = pixels.next() {
                    spot[..3].copy_from_slice(&rgb);
                }
            }
        }
    }

    fn fill(&mut self, area: Area, colour: Rgb) {
        self.paint(area, std::iter::repeat(colour));
    }

    /// Moves what is at `from` to `area`; the two may overlap.
    fn copy(&mut self, area: Area, from: (usize, usize)) {
        let mut row = |row: usize| {
            let source = ((from.1 + row) * self.width + from.0) * 4;
            let target = ((area.y + row) * self.width + area.x) * 4;
            self.rgba.copy_within(source..source + area.width * 4, target);
        };
        if from.1 < area.y {
            (0..area.height).rev().for_each(&mut row);
        } else {
            (0..area.height).for_each(&mut row);
        }
    }
}

fn unreadable(what: &str) -> Ended {
    // i18n: live browser window, error: the picture could not be understood; {} is the technical detail (English)
    Ended::Lost(tr!("The browser's picture could not be read ({}).", what))
}

fn broken(error: impl std::fmt::Display) -> Ended {
    // i18n: live browser window, error: {} is the technical reason
    Ended::Lost(tr!("The connection to the browser was lost: {}.", error))
}

fn rgb(pixel: &[u8]) -> Rgb {
    [pixel[0], pixel[1], pixel[2]]
}

/// The stream's bytes, whatever frames they came in.
struct Incoming<S> {
    frames: S,
    held: Vec<u8>,
    read: usize,
}

impl<S: Stream<Item = Result<Message, Error>> + Unpin> Incoming<S> {
    fn new(frames: S) -> Self {
        Self { frames, held: Vec::new(), read: 0 }
    }

    /// The next `count` bytes.
    async fn take(&mut self, count: usize) -> Result<&[u8], Ended> {
        while self.held.len() - self.read < count {
            self.held.drain(..self.read);
            self.read = 0;
            match self.frames.next().await {
                Some(Ok(Message::Binary(bytes))) => self.held.extend_from_slice(&bytes),
                Some(Ok(Message::Close(said))) => {
                    return Err(match said {
                        // i18n: live browser window, message: the agent's browser is not running any more; its agent was told, and may start it again
                        Some(said) if u16::from(said.code) == BROWSER_GONE => Ended::Lost(tr!(
                            "The agent's browser has closed. The agent has been told; try again in a moment."
                        )),
                        Some(said) if !matches!(said.code, CloseCode::Normal | CloseCode::Away) => {
                            if said.reason.is_empty() { broken(said.code) } else { Ended::Lost(said.reason.to_string()) }
                        }
                        _ => Ended::Closed,
                    });
                }
                Some(Ok(_)) => {}
                Some(Err(Error::ConnectionClosed)) => return Err(Ended::Closed),
                Some(Err(error)) => return Err(broken(error)),
                // i18n: live browser window, the reason after "The connection to the browser was lost:" (lower case, no full stop)
                None => return Err(broken(tr!("it closed without a word"))),
            }
        }
        let from = self.read;
        self.read += count;
        Ok(&self.held[from..self.read])
    }

    async fn u8(&mut self) -> Result<u8, Ended> {
        Ok(self.take(1).await?[0])
    }

    async fn u16(&mut self) -> Result<u16, Ended> {
        Ok(be16(self.take(2).await?))
    }

    async fn u32(&mut self) -> Result<u32, Ended> {
        let bytes = self.take(4).await?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// A length and that many bytes of words.
    async fn words(&mut self) -> Result<String, Ended> {
        let length = self.u32().await? as usize;
        if length > LONGEST_WORDS {
            return Err(unreadable("text length"));
        }
        Ok(String::from_utf8_lossy(self.take(length).await?).into_owned())
    }

    async fn area(&mut self) -> Result<(Area, i32), Ended> {
        let head = self.take(12).await?;
        let side = |at: usize| usize::from(be16(&head[at..]));
        let area = Area { x: side(0), y: side(2), width: side(4), height: side(6) };
        Ok((area, i32::from_be_bytes([head[8], head[9], head[10], head[11]])))
    }
}

fn be16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

/// Opens the browser of handoff `id` on the Host at `base` with the device
/// `token`. Err is a sentence to show: the Host's refusal, or why it could
/// not be reached.
pub async fn open(base: &str, id: &str, token: &str) -> Result<Terminal, String> {
    open_url(base, socket_url(base, &["browser-handoffs", id, "ws"])?, token).await
}

/// Shows the browser in `screen` until it ends, calling `changed` after each
/// update, and carries `inputs` to it. When `inputs` closes the view closes.
pub async fn watch(
    socket: Terminal,
    mut inputs: UnboundedReceiver<Input>,
    screen: &Mutex<Screen>,
    changed: impl Fn(),
) -> Ended {
    let (mut sink, frames) = socket.split();
    let mut incoming = Incoming::new(frames);
    match greet(&mut sink, &mut incoming).await {
        Ok(first) => *lock(screen) = first,
        Err(ended) => return ended,
    }
    changed();
    let (ask, mut asked) = unbounded_channel::<Vec<u8>>();
    let whole = lock(screen).request(false);
    let _ = ask.send(whole);
    let seen = async {
        let mut zlib = Decompress::new(true);
        loop {
            match told(&mut incoming, screen, &mut zlib).await {
                Ok(true) => {
                    changed();
                    let more = lock(screen).request(true);
                    let _ = ask.send(more);
                }
                Ok(false) => {}
                Err(ended) => return ended,
            }
        }
    };
    let worked = async {
        loop {
            let message = tokio::select! {
                Some(request) = asked.recv() => request,
                input = inputs.recv() => match input {
                    Some(input) => input.message(),
                    None => break,
                },
            };
            if let Err(error) = sink.send(Message::Binary(message.into())).await {
                return broken(error);
            }
        }
        let _ = sink.close().await;
        Ended::Closed
    };
    tokio::select! {
        ended = seen => ended,
        ended = worked => ended,
    }
}

fn lock(screen: &Mutex<Screen>) -> std::sync::MutexGuard<'_, Screen> {
    screen.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Input {
    fn message(self) -> Vec<u8> {
        match self {
            Input::Pointer { x, y, buttons } => {
                let mut message = vec![5, buttons];
                message.extend(x.to_be_bytes());
                message.extend(y.to_be_bytes());
                message
            }
            Input::Key { down, symbol } => {
                let mut message = vec![4, u8::from(down), 0, 0];
                message.extend(symbol.to_be_bytes());
                message
            }
        }
    }
}

impl Screen {
    /// Asks for the whole screen: at once, or once something changed.
    fn request(&self, incremental: bool) -> Vec<u8> {
        let side = |side: usize| u16::try_from(side).unwrap_or(u16::MAX).to_be_bytes();
        let mut message = vec![3, u8::from(incremental), 0, 0, 0, 0];
        message.extend(side(self.width));
        message.extend(side(self.height));
        message
    }
}

/// The two ends agree on version, security (none: the Host has already said
/// who this is), pixels and encodings.
async fn greet<K, S>(sink: &mut K, incoming: &mut Incoming<S>) -> Result<Screen, Ended>
where
    K: Sink<Message, Error = Error> + Unpin,
    S: Stream<Item = Result<Message, Error>> + Unpin,
{
    async fn say<K: Sink<Message, Error = Error> + Unpin>(sink: &mut K, bytes: Vec<u8>) -> Result<(), Ended> {
        sink.send(Message::Binary(Bytes::from(bytes))).await.map_err(broken)
    }
    const NONE: u8 = 1;
    let version = incoming.take(12).await?.to_vec();
    if !version.starts_with(b"RFB 003.") {
        return Err(unreadable("not a screen"));
    }
    // 3.3 and 3.7 are the only others there are.
    let minor = match &version[8..11] {
        b"003" => 3,
        b"007" => 7,
        _ => 8,
    };
    say(sink, format!("RFB 003.00{minor}\n").into_bytes()).await?;
    let offered = if minor == 3 {
        vec![u8::try_from(incoming.u32().await?).unwrap_or(0)]
    } else {
        let count = usize::from(incoming.u8().await?);
        incoming.take(count).await?.to_vec()
    };
    if offered.is_empty() || offered == [0] {
        return Err(Ended::Lost(incoming.words().await?));
    }
    if !offered.contains(&NONE) {
        // i18n: live browser window, error: the agent set up the browser with a password this app does not have
        return Err(Ended::Lost(tr!("The agent's browser asks for a password, so it cannot be shown.")));
    }
    if minor > 3 {
        say(sink, vec![NONE]).await?;
    }
    if minor > 7 && incoming.u32().await? != 0 {
        return Err(Ended::Lost(incoming.words().await?));
    }
    // Others may look too: this window does not put them out.
    say(sink, vec![1]).await?;
    let (width, height) = (incoming.u16().await?, incoming.u16().await?);
    let screen = Screen::new(width.into(), height.into())?;
    incoming.take(16).await?;
    incoming.words().await?;
    // 32 bits a pixel, 24 of them colour, true colour; red first in memory.
    let mut format = vec![0, 0, 0, 0, 32, 24, 0, 1];
    for value in [255u16, 255, 255] {
        format.extend(value.to_be_bytes());
    }
    format.extend([0, 8, 16, 0, 0, 0]);
    say(sink, format).await?;
    let wanted = [ZRLE, HEXTILE, COPY_RECT, RAW, DESKTOP_SIZE];
    let mut encodings = vec![2, 0, 0, wanted.len() as u8];
    wanted.iter().for_each(|encoding| encodings.extend(encoding.to_be_bytes()));
    say(sink, encodings).await?;
    Ok(screen)
}

/// Reads one message. True after an update of the picture.
async fn told<S: Stream<Item = Result<Message, Error>> + Unpin>(
    incoming: &mut Incoming<S>,
    screen: &Mutex<Screen>,
    zlib: &mut Decompress,
) -> Result<bool, Ended> {
    match incoming.u8().await? {
        0 => {
            incoming.u8().await?;
            for _ in 0..incoming.u16().await? {
                rectangle(incoming, screen, zlib).await?;
            }
            return Ok(true);
        }
        // A colour map, which true colour does not use.
        1 => {
            incoming.take(3).await?;
            let colours = usize::from(incoming.u16().await?);
            incoming.take(colours * 6).await?;
        }
        // A bell.
        2 => {}
        // Its clipboard, which stays in the browser.
        3 => {
            incoming.take(3).await?;
            incoming.words().await?;
        }
        _ => return Err(unreadable("message")),
    }
    Ok(false)
}

async fn rectangle<S: Stream<Item = Result<Message, Error>> + Unpin>(
    incoming: &mut Incoming<S>,
    screen: &Mutex<Screen>,
    zlib: &mut Decompress,
) -> Result<(), Ended> {
    let (area, encoding) = incoming.area().await?;
    if encoding == DESKTOP_SIZE {
        let resized = Screen::new(area.width, area.height)?;
        *lock(screen) = resized;
        return Ok(());
    }
    if !lock(screen).holds(area) {
        return Err(unreadable("outside the screen"));
    }
    match encoding {
        RAW => {
            let pixels = incoming.take(area.width * area.height * 4).await?;
            lock(screen).paint(area, pixels.as_chunks::<4>().0.iter().map(|pixel| rgb(pixel)));
        }
        COPY_RECT => {
            let from = (usize::from(incoming.u16().await?), usize::from(incoming.u16().await?));
            let mut screen = lock(screen);
            if !screen.holds(Area { x: from.0, y: from.1, ..area }) {
                return Err(unreadable("outside the screen"));
            }
            screen.copy(area, from);
        }
        HEXTILE => hextile(incoming, screen, area).await?,
        ZRLE => {
            let length = incoming.u32().await? as usize;
            // Incompressible pixels, and room for what each tile says of itself.
            if length > LARGEST_SCREEN * 4 {
                return Err(unreadable("picture length"));
            }
            let packed = incoming.take(length).await?;
            zrle(screen, area, zlib, packed)?;
        }
        _ => return Err(unreadable("encoding")),
    }
    Ok(())
}

/// `area` in tiles of `side`, left to right and top to bottom.
fn tiles(area: Area, side: usize) -> impl Iterator<Item = Area> {
    (0..area.height).step_by(side).flat_map(move |down| {
        (0..area.width).step_by(side).map(move |along| Area {
            x: area.x + along,
            y: area.y + down,
            width: side.min(area.width - along),
            height: side.min(area.height - down),
        })
    })
}

async fn hextile<S: Stream<Item = Result<Message, Error>> + Unpin>(
    incoming: &mut Incoming<S>,
    screen: &Mutex<Screen>,
    area: Area,
) -> Result<(), Ended> {
    const PLAIN: u8 = 1;
    const BACKGROUND: u8 = 2;
    const FOREGROUND: u8 = 4;
    const SUBRECTS: u8 = 8;
    const COLOURED: u8 = 16;
    // Both colours stay from tile to tile.
    let (mut background, mut foreground) = ([0; 3], [0; 3]);
    for tile in tiles(area, 16) {
        let how = incoming.u8().await?;
        if how & PLAIN != 0 {
            let pixels = incoming.take(tile.width * tile.height * 4).await?;
            lock(screen).paint(tile, pixels.as_chunks::<4>().0.iter().map(|pixel| rgb(pixel)));
            continue;
        }
        if how & BACKGROUND != 0 {
            background = rgb(incoming.take(4).await?);
        }
        if how & FOREGROUND != 0 {
            foreground = rgb(incoming.take(4).await?);
        }
        lock(screen).fill(tile, background);
        if how & SUBRECTS == 0 {
            continue;
        }
        let count = usize::from(incoming.u8().await?);
        let size = if how & COLOURED != 0 { 6 } else { 2 };
        let parts = incoming.take(count * size).await?;
        let mut screen = lock(screen);
        for part in parts.chunks_exact(size) {
            let (colour, place) = if size == 6 { (rgb(part), &part[4..]) } else { (foreground, part) };
            let (x, y) = (usize::from(place[0] >> 4), usize::from(place[0] & 15));
            let part = Area {
                x: tile.x + x,
                y: tile.y + y,
                width: usize::from(place[1] >> 4) + 1,
                height: usize::from(place[1] & 15) + 1,
            };
            if x + part.width > tile.width || y + part.height > tile.height {
                return Err(unreadable("outside its tile"));
            }
            screen.fill(part, colour);
        }
    }
    Ok(())
}

/// Bytes already here, read in order.
struct Packed<'a>(&'a [u8]);

impl<'a> Packed<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], Ended> {
        let (taken, rest) = self.0.split_at_checked(count).ok_or_else(|| unreadable("picture cut short"))?;
        self.0 = rest;
        Ok(taken)
    }

    fn u8(&mut self) -> Result<u8, Ended> {
        Ok(self.take(1)?[0])
    }

    fn colour(&mut self) -> Result<Rgb, Ended> {
        Ok(rgb(self.take(3)?))
    }

    /// How many pixels a colour goes on for.
    fn run(&mut self) -> Result<usize, Ended> {
        let mut length = 1;
        loop {
            let more = self.u8()?;
            length += usize::from(more);
            if more != 255 {
                return Ok(length);
            }
        }
    }
}

fn zrle(screen: &Mutex<Screen>, area: Area, zlib: &mut Decompress, packed: &[u8]) -> Result<(), Ended> {
    // A tile at its largest is plain runs of one pixel each: four bytes a
    // pixel, and the byte that says so.
    let most = area.width * area.height * 4 + tiles(area, TILE).count() * (1 + 127 * 3);
    let plain = inflated(zlib, packed, most)?;
    let mut data = Packed(&plain);
    let mut pixels: Vec<Rgb> = Vec::with_capacity(TILE * TILE);
    for tile in tiles(area, TILE) {
        let count = tile.width * tile.height;
        pixels.clear();
        match data.u8()? {
            0 => pixels.extend(data.take(count * 3)?.as_chunks::<3>().0.iter().copied()),
            1 => {
                let colour = data.colour()?;
                lock(screen).fill(tile, colour);
                continue;
            }
            size @ 2..=16 => {
                let palette = palette(&mut data, usize::from(size))?;
                let bits = match size {
                    2 => 1,
                    3..=4 => 2,
                    _ => 4,
                };
                for row in data.take((tile.width * bits).div_ceil(8) * tile.height)?.chunks_exact((tile.width * bits).div_ceil(8)) {
                    for along in 0..tile.width {
                        let shift = 8 - bits - (along * bits) % 8;
                        let index = usize::from(row[along * bits / 8] >> shift) & ((1 << bits) - 1);
                        pixels.push(picked(&palette, index)?);
                    }
                }
            }
            128 => {
                while pixels.len() < count {
                    let colour = data.colour()?;
                    let run = data.run()?;
                    extend(&mut pixels, colour, run, count)?;
                }
            }
            size @ 130..=255 => {
                let palette = palette(&mut data, usize::from(size) - 128)?;
                while pixels.len() < count {
                    let index = data.u8()?;
                    let run = if index & 128 != 0 { data.run()? } else { 1 };
                    let colour = picked(&palette, usize::from(index & 127))?;
                    extend(&mut pixels, colour, run, count)?;
                }
            }
            _ => return Err(unreadable("tile")),
        }
        lock(screen).paint(tile, pixels.iter().copied());
    }
    Ok(())
}

fn palette(data: &mut Packed, size: usize) -> Result<Vec<Rgb>, Ended> {
    Ok(data.take(size * 3)?.as_chunks::<3>().0.to_vec())
}

fn picked(palette: &[Rgb], index: usize) -> Result<Rgb, Ended> {
    palette.get(index).copied().ok_or_else(|| unreadable("colour"))
}

fn extend(pixels: &mut Vec<Rgb>, colour: Rgb, run: usize, most: usize) -> Result<(), Ended> {
    if pixels.len() + run > most {
        return Err(unreadable("run"));
    }
    pixels.resize(pixels.len() + run, colour);
    Ok(())
}

/// One rectangle's share of the zlib stream, which goes on from rectangle to
/// rectangle; refused beyond `most` bytes.
fn inflated(zlib: &mut Decompress, packed: &[u8], most: usize) -> Result<Vec<u8>, Ended> {
    let mut plain = Vec::with_capacity(most.min(256 * 1024));
    let start = zlib.total_in();
    loop {
        let used = (zlib.total_in() - start) as usize;
        let before = plain.len();
        let status = zlib
            .decompress_vec(&packed[used..], &mut plain, FlushDecompress::Sync)
            .map_err(|_| unreadable("compression"))?;
        let all_read = (zlib.total_in() - start) as usize == packed.len();
        if plain.len() > most {
            return Err(unreadable("picture length"));
        }
        // Room to spare: there was nothing more to write.
        if status == Status::StreamEnd || (all_read && plain.len() < plain.capacity()) {
            return Ok(plain);
        }
        if plain.len() == plain.capacity() {
            plain.reserve(plain.len().max(64 * 1024));
        } else if plain.len() == before {
            return Err(unreadable("compression"));
        }
    }
}

/// The keys held in the browser. A key let go is the one that was pressed,
/// also where Shift went in between and it now reads as another letter, and
/// none stays down when the window loses the keyboard.
#[derive(Debug, Default)]
pub struct Keys {
    /// What is held, by the key in lower case.
    held: BTreeMap<String, u32>,
}

impl Keys {
    pub fn pressed(&mut self, text: &str, special: Option<u32>) -> Option<Input> {
        let symbol = special.or_else(|| symbol(text))?;
        self.held.insert(text.to_lowercase(), symbol);
        Some(Input::Key { down: true, symbol })
    }

    pub fn released(&mut self, text: &str) -> Option<Input> {
        let symbol = self.held.remove(&text.to_lowercase())?;
        Some(Input::Key { down: false, symbol })
    }

    pub fn all_released(&mut self) -> Vec<Input> {
        std::mem::take(&mut self.held).into_values().map(|symbol| Input::Key { down: false, symbol }).collect()
    }
}

/// The keysym of a character: itself in Latin-1, else its code point in the
/// range X keeps for Unicode.
fn symbol(text: &str) -> Option<u32> {
    let mut characters = text.chars();
    let (character, None) = (characters.next()?, characters.next()) else { return None };
    match u32::from(character) {
        code @ (0x20..=0x7e | 0xa0..=0xff) => Some(code),
        code @ 0x100.. if !(0xe000..=0xf8ff).contains(&code) => Some(0x0100_0000 | code),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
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
}
