//! Films as MP4 and QuickTime, and photos as HEIC and AVIF: boxes in boxes, each with its length
//! and its name. Others of them say at which byte of the file a picture stands, so nothing moves:
//! what goes becomes an empty box of the same length.

use super::exif;
use super::{Bytes, Found, InPlace, Unread, has, number, subtitles};

/// How a photo in such a file is called.
const STILL: [&[u8; 4]; 8] = [
    b"mif1", b"msf1", b"heic", b"heix", b"hevc", b"heim", b"avif", b"avis",
];
/// The tracks a viewer sees or hears, and the clock of them. Every other one is notes: where the
/// film was taken from second to second, how the device was held, whose faces are in it.
const SHOWN: [&[u8; 4]; 9] = [
    b"vide", b"soun", b"text", b"sbtl", b"subt", b"clcp", b"tmcd", b"pict", b"auxv",
];
/// Those of them that are written words.
const WRITTEN: [&[u8; 4]; 3] = [b"text", b"sbtl", b"subt"];
/// So much of them is read at once, and so much of that again with what follows: a place may stand
/// where one piece ends.
const AT_ONCE: u64 = 1024 * 1024;
const AGAIN: u64 = 64;
/// A camera's note with nothing in it.
const EMPTY_NOTE: &[u8] = b"\0\0\0\0MM\0*\0\0\0\x08\0\0\0\0\0\0";

pub(super) fn is_one(head: &[u8]) -> bool {
    let first = head.get(4..8).unwrap_or_default();
    [&b"ftyp"[..], b"moov", b"mdat", b"wide", b"styp"].contains(&first)
}

#[derive(Debug, Clone, Copy)]
struct Box {
    name: [u8; 4],
    at: u64,
    inside: u64,
    end: u64,
}

impl Box {
    fn is(&self, name: &[u8; 4]) -> bool {
        self.name == *name
    }

    fn read(&self, of: &(impl Bytes + ?Sized)) -> Result<Vec<u8>, Unread> {
        let len = usize::try_from(self.end - self.inside).map_err(|_| Unread::Unknown)?;
        let bytes = of.read_at(self.inside, len)?;
        if bytes.len() == len {
            Ok(bytes)
        } else {
            Err(Unread::Unknown)
        }
    }
}

fn boxes(of: &(impl Bytes + ?Sized), mut at: u64, within: u64) -> Result<Vec<Box>, Unread> {
    let mut all = Vec::new();
    // QuickTime ends some lists with four zeros.
    while at + 8 <= within {
        let head = of.read_at(at, 16)?;
        let (Some(len), Some(name)) = (head.get(..4), head.get(4..8)) else {
            return Err(Unread::Unknown);
        };
        let (len, inside) = match number(len) {
            0 => (within - at, at + 8),
            1 => (number(head.get(8..16).ok_or(Unread::Unknown)?), at + 16),
            len => (len, at + 8),
        };
        let end = at.checked_add(len).filter(|end| *end <= within);
        let end = end.filter(|end| *end >= inside).ok_or(Unread::Unknown)?;
        let name = [name[0], name[1], name[2], name[3]];
        all.push(Box {
            name,
            at,
            inside,
            end,
        });
        at = end;
    }
    Ok(all)
}

fn within(all: &[Box], name: &[u8; 4]) -> Result<Box, Unread> {
    let one = all.iter().find(|one| one.is(name)).copied();
    one.ok_or(Unread::Unknown)
}

struct Film<'a, B: ?Sized> {
    of: &'a B,
    len: u64,
    blanks: InPlace,
    place: bool,
}

pub(super) fn look(of: &(impl Bytes + ?Sized), len: u64, sound: bool) -> Result<Found, Unread> {
    let mut film = Film {
        of,
        len,
        blanks: InPlace::default(),
        place: false,
    };
    let top = boxes(of, 0, len)?;
    let pieces = top.iter().any(|one| one.is(b"moof"));
    let kind = top.iter().find(|one| one.is(b"ftyp"));
    let kind = kind
        .map(|one| one.read(of))
        .transpose()?
        .unwrap_or_default();
    let mut brands = kind.as_chunks().0.iter();
    let still = brands.any(|brand| STILL.contains(&brand));
    // It is a film as soon as it has one, whatever it is called.
    let mut sound = sound;
    for moov in top.iter().filter(|one| one.is(b"moov")) {
        let tracks = boxes(of, moov.inside, moov.end)?;
        for track in tracks.into_iter().filter(|one| one.is(b"trak")) {
            sound = sound && !film.is_filmed(track)?;
        }
    }
    for one in top {
        match &one.name {
            b"ftyp" | b"styp" | b"mdat" | b"wide" | b"moof" | b"mfra" | b"sidx" | b"ssix" => {}
            b"moov" => film.moov(one, pieces, sound)?,
            b"meta" if still => film.still(one)?,
            // The short form of a photo, with its notes and its picture in one.
            b"mini" => return Err(Unread::Unknown),
            _ if sound => film.only_places(one)?,
            _ => film.goes(one)?,
        }
    }
    Ok(Found {
        parts: film.blanks.of(len)?,
        place: film.place,
    })
}

impl<B: Bytes + ?Sized> Film<'_, B> {
    /// Leaves an empty box in its place.
    fn goes(&mut self, one: Box) -> Result<(), Unread> {
        let said = one.read(self.of)?;
        self.place |= says_where(&said) || says_where(&one.name);
        let mut begins = self.of.read_at(one.at, (one.inside - one.at) as usize)?;
        for (at, byte) in b"free".iter().enumerate() {
            if let Some(name) = begins.get_mut(4 + at) {
                *name = *byte;
            }
        }
        self.blanks.blank(one.at, begins, one.end - one.at);
        Ok(())
    }

    fn moov(&mut self, moov: Box, pieces: bool, sound: bool) -> Result<(), Unread> {
        let parts = boxes(self.of, moov.inside, moov.end)?;
        for one in parts {
            match &one.name {
                b"trak" => self.track(one, pieces)?,
                b"mvhd" | b"mvex" | b"iods" | b"pssh" => {}
                // The chapters and the cover of a book stand there.
                b"udta" if sound => {
                    for note in boxes(self.of, one.inside, one.end)? {
                        self.only_places(note)?;
                    }
                }
                _ if sound => self.only_places(one)?,
                _ => self.goes(one)?,
            }
        }
        Ok(())
    }

    /// A note of a recording stays, unless it says where. So does its cover.
    fn only_places(&mut self, note: Box) -> Result<(), Unread> {
        let said = note.read(self.of)?;
        if says_where(&note.name) || says_where(&said) {
            return self.goes(note);
        }
        let covers = said.windows(4).enumerate();
        for (at, _) in covers.filter(|(_, name)| *name == b"covr") {
            let Some(from) = at.checked_sub(4) else {
                continue;
            };
            let end = from as u64 + number(&said[from..at]);
            // The picture stands in a box of its own in it, after a word of what kind it is.
            let picture = usize::try_from(end).ok();
            let Some(picture) = picture.and_then(|end| said.get(at + 20..end)) else {
                continue;
            };
            if super::look(picture, picture.len() as u64, "").is_ok_and(|found| found.place) {
                self.place = true;
                self.goes(Box {
                    name: *b"covr",
                    at: note.inside + from as u64,
                    inside: note.inside + at as u64 + 4,
                    end: note.inside + end,
                })?;
            }
        }
        Ok(())
    }

    /// What is in a track, and of what kind it is.
    fn media(&self, parts: &[Box]) -> Result<(Vec<Box>, Vec<u8>), Unread> {
        let media = within(parts, b"mdia")?;
        let media = boxes(self.of, media.inside, media.end)?;
        let handler = within(&media, b"hdlr")?.read(self.of)?;
        let kind = handler.get(8..12).ok_or(Unread::Unknown)?.to_vec();
        Ok((media, kind))
    }

    fn tables(&self, media: &[Box]) -> Result<Vec<Box>, Unread> {
        let minf = within(media, b"minf")?;
        let stbl = within(&boxes(self.of, minf.inside, minf.end)?, b"stbl")?;
        boxes(self.of, stbl.inside, stbl.end)
    }

    /// Whether the track is moving pictures, and not the ones that go with a book's chapters.
    fn is_filmed(&self, track: Box) -> Result<bool, Unread> {
        let (media, kind) = self.media(&boxes(self.of, track.inside, track.end)?)?;
        if kind != b"vide" {
            return Ok(false);
        }
        let written = within(&self.tables(&media)?, b"stsd")?.read(self.of)?;
        let still = [&b"jpeg"[..], b"png "];
        Ok(!written.get(12..16).is_some_and(|how| still.contains(&how)))
    }

    fn track(&mut self, track: Box, pieces: bool) -> Result<(), Unread> {
        let parts = boxes(self.of, track.inside, track.end)?;
        let (media, kind) = self.media(&parts)?;
        let is_one = |names: &[&[u8; 4]]| names.iter().any(|name| name[..] == kind);
        let (shown, written) = (is_one(&SHOWN), is_one(&WRITTEN));
        if !shown || written {
            // Where the film is written piece by piece, its notes stand in every one of them.
            if pieces {
                return Err(Unread::Unknown);
            }
            let samples = self.samples(&media)?;
            let says_where = written && self.say_where(&samples)?;
            self.place |= says_where;
            if !shown || says_where {
                for (from, len) in samples {
                    self.blanks.blank(from, Vec::new(), len);
                }
                return self.goes(track);
            }
        }
        let keeps: [&[u8; 4]; 6] = [b"tkhd", b"edts", b"mdia", b"tref", b"tapt", b"load"];
        for one in parts {
            if !keeps.iter().any(|name| one.is(name)) {
                self.goes(one)?;
            }
        }
        for one in media {
            if !matches!(&one.name, b"mdhd" | b"hdlr" | b"minf" | b"elng") {
                self.goes(one)?;
            }
        }
        Ok(())
    }

    /// Whether subtitles are a camera's, which wrote its position there.
    fn say_where(&self, samples: &[(u64, u64)]) -> Result<bool, Unread> {
        for (from, len) in samples {
            let end = from.checked_add(*len).filter(|end| *end <= self.len);
            let end = end.ok_or(Unread::Unknown)?;
            let mut at = *from;
            while at < end {
                let most = (end - at).min(AT_ONCE + AGAIN) as usize;
                if subtitles::name_a_place(&self.of.read_at(at, most)?) {
                    return Ok(true);
                }
                at += AT_ONCE;
            }
        }
        Ok(false)
    }

    /// Where what a track has stands among the pictures of the film, and how much it is.
    fn samples(&self, media: &[Box]) -> Result<Vec<(u64, u64)>, Unread> {
        let tables = self.tables(media)?;
        let sizes = Sizes::read(&within(&tables, b"stsz")?.read(self.of)?)?;
        let (wide, starts) = match within(&tables, b"stco") {
            Ok(starts) => (4, starts),
            Err(_) => (8, within(&tables, b"co64")?),
        };
        let starts = starts.read(self.of)?;
        let starts = rows(&starts, 4, wide)?;
        let runs = within(&tables, b"stsc")?.read(self.of)?;
        let runs = rows(&runs, 4, 12)?;
        let mut runs = runs
            .map(|run| (number(&run[..4]), number(&run[4..8])))
            .peekable();
        let (mut each, mut sample) = (0, 0);
        let mut ranges: Vec<(u64, u64)> = Vec::new();
        for (chunk, start) in (1u64..).zip(starts) {
            while let Some((_, count)) = runs.next_if(|(first, _)| *first <= chunk) {
                each = count;
            }
            let last = sizes.count.min(sample + each);
            let len = sizes.sum(sample, last)?;
            sample = last;
            let start = number(start);
            match ranges.last_mut() {
                Some((from, had)) if *from + *had == start => *had += len,
                _ => ranges.push((start, len)),
            }
        }
        if sample < sizes.count {
            return Err(Unread::Unknown);
        }
        Ok(ranges)
    }

    /// A photo: its notes are items beside the picture's own.
    fn still(&mut self, meta: Box) -> Result<(), Unread> {
        let parts = boxes(self.of, meta.inside + 4, meta.end)?;
        let (mut notes, mut places, mut data) = (Vec::new(), None, None);
        for one in parts {
            match &one.name {
                b"iinf" => notes = self.notes(one)?,
                b"iloc" => places = Some(one.read(self.of)?),
                b"idat" => data = Some(one),
                b"hdlr" | b"pitm" | b"iref" | b"iprp" | b"dinf" | b"grpl" => {}
                _ => self.goes(one)?,
            }
        }
        for (item, of_item) in where_items_are(&places.unwrap_or_default())? {
            let Some((_, exif)) = notes.iter().find(|(note, _)| *note == item) else {
                continue;
            };
            let begins = match of_item.stands {
                0 => 0,
                1 => data.ok_or(Unread::Unknown)?.inside,
                _ => return Err(Unread::Unknown),
            };
            let mut said = Vec::new();
            for (from, len) in of_item.pieces {
                let from = begins.checked_add(from).ok_or(Unread::Unknown)?;
                let end = from.checked_add(len).filter(|end| *end <= self.len);
                if len == 0 || end.is_none() {
                    return Err(Unread::Unknown);
                }
                let most = usize::try_from(len).map_err(|_| Unread::Unknown)?;
                said.extend(self.of.read_at(from, most)?);
                let note = EMPTY_NOTE.to_vec();
                let first = *exif && said.len() == most && most >= note.len();
                let begins = if first { note } else { Vec::new() };
                self.blanks.blank(from, begins, len);
            }
            self.place |= match exif {
                // The place of the note in it stands before it.
                true => {
                    let begins = said.get(..4).map_or(0, number) as usize;
                    exif::read(said.get(4 + begins..).unwrap_or_default()).place
                }
                false => exif::text_names_a_place(&said),
            };
        }
        Ok(())
    }

    /// The items that are notes, and whether each is a camera's.
    fn notes(&self, iinf: Box) -> Result<Vec<(u64, bool)>, Unread> {
        let version = number(&self.of.read_at(iinf.inside, 1)?);
        let counted = if version == 0 { 6 } else { 8 };
        let mut notes = Vec::new();
        for one in boxes(self.of, iinf.inside + counted, iinf.end)? {
            let said = one.read(self.of)?;
            let (id, kind) = match said.first() {
                Some(2) => (said.get(4..6), said.get(8..12)),
                Some(3) => (said.get(4..8), said.get(10..14)),
                _ => return Err(Unread::Unknown),
            };
            let (Some(id), Some(kind)) = (id, kind) else {
                return Err(Unread::Unknown);
            };
            if matches!(kind, b"Exif" | b"mime" | b"uri ") {
                notes.push((number(id), kind == b"Exif"));
            }
        }
        Ok(notes)
    }
}

/// The name of a note that says where, or a note in which one stands.
fn says_where(said: &[u8]) -> bool {
    [&b"\xa9xyz"[..], b"loci", b".location."]
        .iter()
        .any(|name| has(said, name))
        || exif::text_names_a_place(said)
}

/// The rows of a table that begins with how many there are.
fn rows(table: &[u8], at: usize, wide: usize) -> Result<std::slice::ChunksExact<'_, u8>, Unread> {
    let count = table.get(at..at + 4).map(number).ok_or(Unread::Unknown)?;
    let len = usize::try_from(count)
        .ok()
        .and_then(|it| it.checked_mul(wide));
    let rows = len.and_then(|len| table.get(at + 4..)?.get(..len));
    Ok(rows.ok_or(Unread::Unknown)?.chunks_exact(wide))
}

/// How long each sample of a track is.
struct Sizes {
    count: u64,
    all: u64,
    each: Vec<u64>,
}

impl Sizes {
    fn read(table: &[u8]) -> Result<Self, Unread> {
        let all = table.get(4..8).map(number).ok_or(Unread::Unknown)?;
        let count = table.get(8..12).map(number).ok_or(Unread::Unknown)?;
        let each = match all {
            0 => rows(table, 8, 4)?.map(number).collect(),
            _ => Vec::new(),
        };
        Ok(Self { count, all, each })
    }

    fn sum(&self, from: u64, to: u64) -> Result<u64, Unread> {
        if self.all > 0 {
            return self.all.checked_mul(to - from).ok_or(Unread::Unknown);
        }
        let each = self.each.get(from as usize..to as usize);
        Ok(each.ok_or(Unread::Unknown)?.iter().sum())
    }
}

/// Where an item of a photo stands.
struct Item {
    /// `0`: in the file. `1`: in the box of its own for them.
    stands: usize,
    pieces: Vec<(u64, u64)>,
}

/// Reads one number after another.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn next(&mut self, wide: usize) -> Result<u64, Unread> {
        let (one, rest) = self.0.split_at_checked(wide).ok_or(Unread::Unknown)?;
        self.0 = rest;
        Ok(number(one))
    }
}

fn where_items_are(iloc: &[u8]) -> Result<Vec<(u64, Item)>, Unread> {
    if iloc.is_empty() {
        return Ok(Vec::new());
    }
    let mut read = Reader(iloc);
    let version = read.next(1)?;
    read.next(3)?;
    let wide = read.next(2)? as usize;
    let (offset, length) = (wide >> 12, (wide >> 8) & 15);
    let (base, index) = ((wide >> 4) & 15, if version == 0 { 0 } else { wide & 15 });
    if version > 2 || [offset, length, base, index].iter().any(|wide| *wide > 8) {
        return Err(Unread::Unknown);
    }
    let named = if version == 2 { 4 } else { 2 };
    let count = read.next(named)?;
    let mut items = Vec::new();
    for _ in 0..count {
        let id = read.next(named)?;
        let stands = if version == 0 { 0 } else { read.next(2)? & 15 };
        read.next(2)?;
        let begins = read.next(base)?;
        let pieces = (0..read.next(2)?).map(|_| {
            read.next(index)?;
            let from = begins.checked_add(read.next(offset)?);
            Ok((from.ok_or(Unread::Unknown)?, read.next(length)?))
        });
        let pieces = pieces.collect::<Result<_, Unread>>()?;
        let stands = stands as usize;
        items.push((id, Item { stands, pieces }));
    }
    Ok(items)
}
