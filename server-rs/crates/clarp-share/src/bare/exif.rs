//! The notes a camera writes: Exif, which is a small TIFF file, and XMP, which is a text.

use super::has;

const ORIENTATION: u64 = 0x0112;
const PLACE: u64 = 0x8825;

/// What is asked of such a note.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Note {
    /// How the picture is to be turned, where it is not upright: 2 to 8.
    pub turned: Option<u8>,
    pub place: bool,
}

pub(super) fn is_tiff(head: &[u8]) -> bool {
    head.starts_with(b"II*\0") || head.starts_with(b"MM\0*")
}

struct Tiff<'a> {
    bytes: &'a [u8],
    little: bool,
}

impl Tiff<'_> {
    fn number(&self, at: usize, len: usize) -> Option<u64> {
        let bytes = self.bytes.get(at..at.checked_add(len)?)?;
        let join = |sum: u64, byte: &u8| (sum << 8) | u64::from(*byte);
        Some(if self.little {
            bytes.iter().rev().fold(0, join)
        } else {
            bytes.iter().fold(0, join)
        })
    }

    /// The entries of a table of it: what each is, and where its value stands.
    fn entries(&self, at: u64) -> Vec<(u64, usize)> {
        let Ok(at) = usize::try_from(at) else {
            return Vec::new();
        };
        let count = self.number(at, 2).unwrap_or(0) as usize;
        (0..count)
            .map_while(|entry| {
                let entry = at + 2 + entry * 12;
                Some((self.number(entry, 2)?, entry + 8))
            })
            .collect()
    }
}

/// Reads such a note as far as it can be read.
pub(super) fn read(tiff: &[u8]) -> Note {
    let mut note = Note::default();
    if !is_tiff(tiff) {
        return note;
    }
    let tiff = Tiff {
        bytes: tiff,
        little: tiff.starts_with(b"II"),
    };
    for (tag, value) in tiff.entries(tiff.number(4, 4).unwrap_or(0)) {
        if tag == ORIENTATION {
            let turned = tiff.number(value, 2).and_then(|it| u8::try_from(it).ok());
            note.turned = turned.filter(|it| (2..=8).contains(it));
        }
        if tag == PLACE {
            let place = tiff.entries(tiff.number(value, 4).unwrap_or(0));
            // Latitude and longitude. Some cameras keep an empty table there.
            note.place |= place.iter().any(|(tag, _)| matches!(tag, 2 | 4));
        }
    }
    note
}

/// A note that says how the picture is to be turned and nothing else.
pub(super) fn only_turned(turned: u8) -> Vec<u8> {
    let mut note = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".to_vec();
    note.extend([turned, 0, 0, 0, 0, 0, 0]);
    note
}

/// Whether an XMP text says where.
pub(super) fn text_names_a_place(text: &[u8]) -> bool {
    [
        &b"GPSLatitude"[..],
        b"photoshop:City",
        b"Iptc4xmpCore:Location",
        b"LocationShown",
        b"LocationCreated",
    ]
    .iter()
    .any(|words| has(text, words))
}
