//! Photos: JPEG, PNG, WebP and GIF. Their notes stand in pieces of their own, which are left out.

use super::exif::{self, Note};
use super::{Found, Pieces, Unread, be16, has, number};

pub(super) const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

fn found(pieces: Pieces, len: usize, place: bool) -> Found {
    Found {
        parts: pieces.of(len as u64),
        place,
    }
}

/// The city, the part of it, the province and the country in the notes of a picture agency.
fn agency_names_a_place(segment: &[u8]) -> bool {
    [90, 92, 95, 101]
        .iter()
        .any(|field| has(segment, &[0x1c, 2, *field]))
}

pub(super) fn jpeg(of: &[u8]) -> Result<Found, Unread> {
    let mut pieces = Pieces::default();
    let (mut at, mut place, mut turned) = (2, false, false);
    pieces.keep(0, 2);
    while at < of.len() {
        if of[at] != 0xff {
            return Err(Unread::Unknown);
        }
        let Some(marker) = of.get(at + 1) else { break };
        match marker {
            // Filling before a marker.
            0xff => {
                at += 1;
                continue;
            }
            // The end. What a telephone hangs on behind it, a film or a second picture, goes.
            0xd9 => {
                pieces.keep(at as u64, 2);
                return Ok(found(pieces, of.len(), place));
            }
            0x01 | 0xd0..=0xd8 => {
                pieces.keep(at as u64, 2);
                at += 2;
                continue;
            }
            _ => {}
        }
        let len = be16(of, at + 2).filter(|len| *len >= 2);
        let end = at + 2 + len.ok_or(Unread::Unknown)?;
        let said = of.get(at + 4..end).ok_or(Unread::Unknown)?;
        let keep = match marker {
            0xe0 => said.starts_with(b"JFIF\0"),
            0xe2 => said.starts_with(b"ICC_PROFILE\0"),
            0xee => said.starts_with(b"Adobe"),
            0xe1 => {
                if let Some(tiff) = said.strip_prefix(b"Exif\0\0") {
                    let note = exif::read(tiff);
                    place |= note.place;
                    if let Some(turn) = note.turned.filter(|_| !turned) {
                        turned = true;
                        let note = [b"Exif\0\0".to_vec(), exif::only_turned(turn)].concat();
                        let len = (note.len() as u16 + 2).to_be_bytes();
                        pieces.write([&[0xff, 0xe1], &len[..], &note].concat());
                    }
                } else {
                    place |= exif::text_names_a_place(said);
                }
                false
            }
            0xed => {
                place |= agency_names_a_place(said);
                false
            }
            0xe3..=0xef | 0xfe => false,
            _ => true,
        };
        if keep {
            pieces.keep(at as u64, (end - at) as u64);
        }
        at = end;
        if *marker == 0xda {
            // The picture itself, up to the next marker that is none of its own.
            let own = |two: &[u8]| two[0] != 0xff || matches!(two[1], 0 | 0xd0..=0xd7 | 0xff);
            let rest = of[end..].windows(2).position(|two| !own(two));
            at = rest.map_or(of.len(), |rest| end + rest);
            pieces.keep(end as u64, (at - end) as u64);
        }
    }
    // It was cut off before its end, and is shown as far as it goes.
    Ok(found(pieces, of.len(), place))
}

/// The pieces of a PNG that say how it looks.
const SHOWN: [&[u8; 4]; 19] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"cHRM", b"gAMA", b"iCCP", b"sBIT", b"sRGB",
    b"cICP", b"mDCV", b"cLLI", b"bKGD", b"hIST", b"pHYs", b"acTL", b"fcTL", b"fdAT",
];

pub(super) fn checksum(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |sum, byte| {
        (0..8).fold(sum ^ u32::from(*byte), |sum, _| {
            (sum >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(sum & 1))
        })
    })
}

pub(super) fn png(of: &[u8]) -> Result<Found, Unread> {
    let mut pieces = Pieces::default();
    pieces.keep(0, PNG.len() as u64);
    let (mut at, mut place) = (PNG.len(), false);
    while at < of.len() {
        let head = of.get(at..at + 8).ok_or(Unread::Unknown)?;
        let len = number(&head[..4]) as usize;
        let end = at + 8 + len + 4;
        let Some(said) = of.get(at + 8..at + 8 + len).filter(|_| end <= of.len()) else {
            return Err(Unread::Unknown);
        };
        let name = &head[4..];
        if SHOWN.iter().any(|shown| shown[..] == *name) {
            pieces.keep(at as u64, (end - at) as u64);
        }
        match name {
            b"eXIf" => {
                let note = exif::read(said);
                place |= note.place;
                if let Some(turned) = note.turned {
                    let note = exif::only_turned(turned);
                    let len = (note.len() as u32).to_be_bytes();
                    let said = [b"eXIf", &note[..]].concat();
                    let sum = checksum(&said).to_be_bytes();
                    pieces.write([&len[..], &said, &sum].concat());
                }
            }
            b"iTXt" | b"tEXt" => place |= exif::text_names_a_place(said),
            // What stands behind the end is no part of the picture.
            b"IEND" => break,
            _ => {}
        }
        at = end;
    }
    Ok(found(pieces, of.len(), place))
}

pub(super) fn webp(of: &[u8]) -> Result<Found, Unread> {
    const NOTE: u8 = 0x08;
    const TEXT: u8 = 0x04;
    let little = |at: usize| {
        let four = of.get(at..at + 4)?;
        Some(
            four.iter()
                .rev()
                .fold(0, |sum, byte| (sum << 8) | usize::from(*byte)),
        )
    };
    let whole = little(4).map(|len| len + 8).filter(|end| *end <= of.len());
    let whole = whole.ok_or(Unread::Unknown)?;
    let mut note = Note::default();
    let mut kept = Vec::new();
    let mut at = 12;
    while at < whole {
        let (Some(name), Some(len)) = (of.get(at..at + 4), little(at + 4)) else {
            return Err(Unread::Unknown);
        };
        let said = of.get(at + 8..at + 8 + len).ok_or(Unread::Unknown)?;
        // Each begins at an even place.
        let end = (at + 8 + len + len % 2).min(of.len());
        match name {
            b"EXIF" => {
                let found = exif::read(said.strip_prefix(b"Exif\0\0").unwrap_or(said));
                note.place |= found.place;
                note.turned = note.turned.or(found.turned);
            }
            b"XMP " => note.place |= exif::text_names_a_place(said),
            b"VP8X" | b"VP8 " | b"VP8L" | b"ALPH" | b"ANIM" | b"ANMF" | b"ICCP" => {
                kept.push((name, at, end));
            }
            _ => {}
        }
        at = end;
    }
    let turned = note.turned.map(exif::only_turned).unwrap_or_default();
    let mut behind = Vec::new();
    if !turned.is_empty() {
        behind.extend(b"EXIF");
        behind.extend((turned.len() as u32).to_le_bytes());
        behind.extend(&turned);
        behind.resize(behind.len() + turned.len() % 2, 0);
    }
    let len = kept.iter().map(|(_, from, to)| to - from).sum::<usize>() + 4 + behind.len();
    if len + 8 == of.len() && note == Note::default() {
        return Ok(Found::AS_IT_IS);
    }
    let mut pieces = Pieces::default();
    let len = u32::try_from(len).map_err(|_| Unread::Unknown)?;
    pieces.write([b"RIFF", &len.to_le_bytes()[..], b"WEBP"].concat());
    for (name, from, to) in kept {
        let (from, to) = (from as u64, to as u64);
        let flags = of.get(from as usize + 8).copied().unwrap_or(0);
        if name == b"VP8X" && to > from + 9 {
            let flags = flags & !(NOTE | TEXT) | if behind.is_empty() { 0 } else { NOTE };
            pieces.keep(from, 8);
            pieces.write(vec![flags]);
            pieces.keep(from + 9, to - from - 9);
        } else {
            pieces.keep(from, to - from);
        }
    }
    pieces.write(behind);
    Ok(found(pieces, of.len(), note.place))
}

pub(super) fn gif(of: &[u8]) -> Result<Found, Unread> {
    let colors = |flags: u8| match flags & 0x80 {
        0 => 0,
        _ => 3 << ((flags & 7) + 1),
    };
    // Small pieces one after another, each with its length before it, up to an empty one.
    let pieces_end = |mut at: usize| {
        loop {
            match usize::from(*of.get(at)?) {
                0 => return Some(at + 1),
                len => at += len + 1,
            }
        }
    };
    let flags = of.get(10).ok_or(Unread::Unknown)?;
    let mut at = 13 + colors(*flags);
    let (mut pieces, mut place) = (Pieces::default(), false);
    pieces.keep(0, at.min(of.len()) as u64);
    while let Some(begins) = of.get(at) {
        let (end, keep) = match begins {
            0x3b => {
                pieces.keep(at as u64, 1);
                break;
            }
            0x2c => {
                let flags = of.get(at + 9).ok_or(Unread::Unknown)?;
                (pieces_end(at + 11 + colors(*flags)), true)
            }
            0x21 => {
                let end = pieces_end(at + 2);
                let said = end.and_then(|end| of.get(at + 2..end)).unwrap_or_default();
                let keep = match of.get(at + 1) {
                    Some(0xf9 | 0x01) => true,
                    // How often it is repeated, and its colors.
                    Some(0xff) => [
                        &b"\x0bNETSCAPE2.0"[..],
                        b"\x0bANIMEXTS1.0",
                        b"\x0bICCRGBG1012",
                    ]
                    .iter()
                    .any(|name| said.starts_with(name)),
                    _ => false,
                };
                place |= !keep && exif::text_names_a_place(said);
                (end, keep)
            }
            _ => return Err(Unread::Unknown),
        };
        let end = end.filter(|end| *end <= of.len()).ok_or(Unread::Unknown)?;
        if keep {
            pieces.keep(at as u64, (end - at) as u64);
        }
        at = end;
    }
    Ok(found(pieces, of.len(), place))
}
