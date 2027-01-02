//! Files put together by hand, each with a note in it that must not go out.

use std::io::Read as _;

use super::*;

const CANARY: &[u8] = b"canary-note";

fn goes_out(of: &[u8], content_type: &str) -> (Vec<u8>, bool) {
    let found = look(of, of.len() as u64, content_type).unwrap();
    let Some(parts) = found.parts else {
        return (of.to_vec(), found.place);
    };
    let mut out = Vec::new();
    Bare::new(Of(of), parts).read_to_end(&mut out).unwrap();
    (out, found.place)
}

struct Of<'a>(&'a [u8]);

impl Bytes for Of<'_> {
    /// Little at a time, as a store may.
    fn read_at(&self, from: u64, most: usize) -> io::Result<Vec<u8>> {
        self.0.read_at(from, most.min(7))
    }
}

/// A camera's note: how the picture is turned, and where it was taken.
pub(super) fn note(turned: u8, place: bool) -> Vec<u8> {
    let mut note = b"MM\0*\0\0\0\x08\0\x02\x01\x12\0\x03\0\0\0\x01\0".to_vec();
    note.extend([turned, 0, 0]);
    note.extend(b"\x88\x25\0\x04\0\0\0\x01\0\0\0\x26\0\0\0\0");
    assert_eq!(note.len(), 0x26);
    note.extend([0, 1, 0, if place { 2 } else { 0 }]);
    note.extend([0, 5, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0]);
    note.extend(CANARY);
    note
}

pub(super) fn segment(marker: u8, said: &[u8]) -> Vec<u8> {
    let len = (said.len() as u16 + 2).to_be_bytes();
    [&[0xff, marker], &len[..], said].concat()
}

#[test]
fn a_photo_keeps_its_picture_and_how_it_is_turned() {
    let picture = b"\x01\xff\0\xff\xd0\x02";
    let exif = [b"Exif\0\0", &note(6, true)[..]].concat();
    let jpeg = [
        b"\xff\xd8".to_vec(),
        segment(0xe0, b"JFIF\0rest"),
        segment(0xe1, &exif),
        segment(0xe1, b"http://ns.adobe.com/xap/1.0/\0canary-note"),
        segment(0xe2, b"ICC_PROFILE\0colors"),
        segment(0xe2, b"MPF\0canary-note"),
        segment(0xed, CANARY),
        segment(0xfe, CANARY),
        segment(0xdb, b"table"),
        segment(0xda, b"scan"),
        picture.to_vec(),
        segment(0xc4, b"more"),
        segment(0xda, b"scan"),
        picture.to_vec(),
        b"\xff\xd9".to_vec(),
        b"a film canary-note".to_vec(),
    ]
    .concat();
    let (out, place) = goes_out(&jpeg, "image/jpeg");
    let turned = [b"Exif\0\0", &exif::only_turned(6)[..]].concat();
    let expected = [
        b"\xff\xd8".to_vec(),
        segment(0xe0, b"JFIF\0rest"),
        segment(0xe1, &turned),
        segment(0xe2, b"ICC_PROFILE\0colors"),
        segment(0xdb, b"table"),
        segment(0xda, b"scan"),
        picture.to_vec(),
        segment(0xc4, b"more"),
        segment(0xda, b"scan"),
        picture.to_vec(),
        b"\xff\xd9".to_vec(),
    ]
    .concat();
    assert_eq!(out, expected);
    assert!(place);
    // What has nothing in it goes as it is, and is not read twice.
    let again = look(&out[..], out.len() as u64, "image/jpeg").unwrap();
    assert!(!again.place);
    assert_eq!(goes_out(&out, "image/jpeg").0, out);
}

pub(super) fn chunk(name: &[u8; 4], said: &[u8]) -> Vec<u8> {
    [&(said.len() as u32).to_be_bytes()[..], name, said, b"sum!"].concat()
}

#[test]
fn a_png_keeps_what_it_shows() {
    let png = |chunks: &[Vec<u8>]| [picture::PNG, &chunks.concat()].concat();
    let shown = [
        chunk(b"IHDR", b"head"),
        chunk(b"IDAT", b"picture"),
        chunk(b"IEND", b""),
    ];
    let [head, data, end] = shown.clone();
    let whole = png(&[
        head.clone(),
        chunk(b"eXIf", &note(1, true)),
        chunk(b"tEXt", CANARY),
        chunk(b"caBX", CANARY),
        data.clone(),
        end.clone(),
        CANARY.to_vec(),
    ]);
    assert_eq!(goes_out(&whole, "image/png"), (png(&shown), true));
    // A note that says how it is turned is written anew, with its checksum.
    let turned = png(&[head, chunk(b"eXIf", &note(3, false)), data, end]);
    let (out, place) = goes_out(&turned, "image/png");
    assert!(has(&out, &exif::only_turned(3)) && !has(&out, CANARY) && !place);
    assert_eq!(picture::checksum(b"123456789"), 0xcbf4_3926);
}

#[test]
fn a_webp_keeps_what_it_shows() {
    let chunk = |name: &[u8; 4], said: &[u8]| {
        let pad = vec![0; said.len() % 2];
        [name, &(said.len() as u32).to_le_bytes()[..], said, &pad].concat()
    };
    let webp = |chunks: &[Vec<u8>]| {
        let said = chunks.concat();
        let len = (said.len() as u32 + 4).to_le_bytes();
        [b"RIFF", &len[..], b"WEBP", &said].concat()
    };
    let flagged = |flags: u8| chunk(b"VP8X", &[flags, 0, 0, 0, 9, 0, 0, 9, 0, 0]);
    let (data, text) = (chunk(b"VP8 ", b"odd"), chunk(b"XMP ", CANARY));
    let upright = webp(&[
        flagged(0x3c),
        data.clone(),
        chunk(b"EXIF", &note(1, true)),
        text.clone(),
    ]);
    let bare = webp(&[flagged(0x30), data.clone()]);
    assert_eq!(goes_out(&upright, "image/webp"), (bare.clone(), true));
    assert_eq!(goes_out(&bare, "image/webp"), (bare, false));
    let turned = webp(&[
        flagged(0x3c),
        data.clone(),
        chunk(b"EXIF", &note(8, false)),
        text,
    ]);
    let bare = webp(&[flagged(0x38), data, chunk(b"EXIF", &exif::only_turned(8))]);
    assert_eq!(goes_out(&turned, "image/webp"), (bare, false));
}

#[test]
fn a_gif_keeps_its_pictures_and_how_often_it_is_repeated() {
    let begins = b"GIF89a\x01\0\x01\0\x80\0\0aaabbb".to_vec();
    let again = b"\x21\xff\x0bNETSCAPE2.0\x03\x01\0\0\0".to_vec();
    let picture = b"\x21\xf9\x04\0\0\0\0\0\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0".to_vec();
    let comment = [b"\x21\xfe\x0b", CANARY, b"\0"].concat();
    let text = [b"\x21\xff\x0bXMP DataXMP\x0b", CANARY, b"\0"].concat();
    let ends = b"\x3b".to_vec();
    let whole = [
        &begins[..],
        &again,
        &comment,
        &text,
        &picture,
        &ends,
        CANARY,
    ]
    .concat();
    let bare = [begins, again, picture, ends].concat();
    assert_eq!(goes_out(&whole, "image/gif"), (bare, false));
}

fn boxed(name: &[u8; 4], inside: &[Vec<u8>]) -> Vec<u8> {
    let inside = inside.concat();
    [&(inside.len() as u32 + 8).to_be_bytes()[..], name, &inside].concat()
}

fn words(numbers: &[u32]) -> Vec<u8> {
    numbers.iter().flat_map(|one| one.to_be_bytes()).collect()
}

/// A track of two chunks, which begin there.
fn track(handler: &[u8; 4], starts: [u32; 2], sizes: &[u32], more: Vec<u8>) -> Vec<u8> {
    let sizes = [&[0, 0, sizes.len() as u32], sizes].concat();
    let tables = boxed(
        b"stbl",
        &[
            boxed(b"stsd", &[words(&[0, 0])]),
            boxed(b"stsc", &[words(&[0, 1, 1, 2, 1])]),
            boxed(b"stsz", &[words(&sizes)]),
            boxed(b"stco", &[words(&[0, 2, starts[0], starts[1]])]),
        ],
    );
    let kind = [&[0; 8][..], handler, b"\0\0\0\0"].concat();
    let media = boxed(
        b"mdia",
        &[boxed(b"hdlr", &[kind]), boxed(b"minf", &[tables])],
    );
    boxed(b"trak", &[boxed(b"tkhd", &[words(&[0])]), media, more])
}

fn film(pieces: bool) -> Vec<u8> {
    let begins = boxed(b"ftyp", &[b"qt  \0\0\0\0qt  ".to_vec()]);
    // Pictures, notes, pictures, notes: 4 + 4, 5 + 6, 4 + 4 and 7 + 0 bytes.
    let data = boxed(b"mdat", &[b"PICTPICTcanarynoteFPICTPICTcanary!".to_vec()]);
    let at = begins.len() as u32 + 8;
    let place = boxed(
        b"udta",
        &[boxed(b"\xa9xyz", &[b"+10.00+020.00/canary".to_vec()])],
    );
    let mut tracks = vec![
        boxed(b"mvhd", &[words(&[1])]),
        track(
            b"vide",
            [at, at + 19],
            &[4, 4, 4, 4],
            boxed(b"meta", &[CANARY.to_vec()]),
        ),
        track(b"meta", [at + 8, at + 27], &[5, 6, 7, 0], Vec::new()),
        place,
    ];
    let mut whole = [begins, data].concat();
    if pieces {
        tracks.push(boxed(b"mvex", &[]));
        whole.extend(boxed(b"moof", &[]));
    }
    whole.extend(boxed(b"moov", &tracks));
    whole.extend(boxed(b"uuid", &[CANARY.to_vec()]));
    whole
}

#[test]
fn a_film_keeps_its_pictures_where_they_were_and_none_of_its_notes() {
    let whole = film(false);
    let (out, place) = goes_out(&whole, "video/quicktime");
    assert_eq!(out.len(), whole.len());
    assert!(place && !has(&out, b"canary") && !has(&out, b"+10.00"));
    assert!(has(
        &out,
        b"PICTPICT\0\0\0\0\0\0\0\0\0\0\0PICTPICT\0\0\0\0\0\0\0"
    ));
    assert!(has(&out, b"vide") && !has(&out, b"xyz") && !has(&out, b"uuid"));
    assert_eq!(goes_out(&out, "video/quicktime"), (out, false));
    // Notes that stand in every piece of a film are not found one by one.
    let found = look(&film(true)[..], film(true).len() as u64, "video/mp4");
    assert!(matches!(found, Err(Unread::Unknown)));
}

/// A film with subtitles, in two pieces of a line each.
fn subtitled(kind: &[u8; 4], lines: [&str; 2]) -> Vec<u8> {
    let begins = boxed(b"ftyp", &[b"isom\0\0\0\0isom".to_vec()]);
    let data = [b"PICT", lines[0].as_bytes(), b"PICT", lines[1].as_bytes()].concat();
    let at = begins.len() as u32 + 8;
    let (one, two) = (lines[0].len() as u32, lines[1].len() as u32);
    let tracks = [
        track(b"vide", [at, at + 4 + one], &[4, 4], Vec::new()),
        track(kind, [at + 4, at + 8 + one], &[one, two], Vec::new()),
    ];
    let mut whole = [begins, boxed(b"mdat", &[data])].concat();
    // One of each track's two pictures stands in either chunk.
    whole.extend(boxed(b"moov", &tracks));
    let runs = words(&[0, 1, 1, 2, 1]);
    let single = words(&[0, 1, 1, 1, 1]);
    while let Some(at) = whole.windows(runs.len()).position(|found| found == runs) {
        whole[at..at + runs.len()].copy_from_slice(&single);
    }
    whole
}

#[test]
fn subtitles_stay_unless_a_camera_wrote_its_place_there() {
    for kind in [b"text", b"sbtl", b"subt"] {
        let whole = subtitled(kind, ["Where are we?", "At home."]);
        assert_eq!(goes_out(&whole, "video/mp4"), (whole, false));
        let whole = subtitled(kind, ["canary 1", "GPS(013.3777,52.5163,15)"]);
        let (out, place) = goes_out(&whole, "video/mp4");
        assert!(place && out.len() == whole.len() && !has(&out, kind));
        assert!(has(&out, b"PICT\0") && !has(&out, b"canary") && !has(&out, b"52.5"));
    }
}

#[test]
fn a_recording_keeps_its_chapters_and_loses_its_place() {
    let notes = boxed(
        b"udta",
        &[
            boxed(b"chpl", &[b"One".to_vec()]),
            boxed(b"\xa9xyz", &[CANARY.to_vec()]),
        ],
    );
    let whole = [
        boxed(b"ftyp", &[b"M4A ".to_vec()]),
        boxed(b"moov", &[notes]),
    ]
    .concat();
    let (out, place) = goes_out(&whole, "audio/mp4");
    assert!(place && has(&out, b"One") && !has(&out, CANARY) && out.len() == whole.len());
}

/// A recording of a telephone has its place beside its notes, and a cover is a photo.
#[test]
fn a_recording_loses_a_place_wherever_it_stands() {
    let began = boxed(b"ftyp", &[b"M4A ".to_vec()]);
    let whole = |more: Vec<u8>| {
        let sound = track(b"soun", [0, 0], &[4, 4, 4, 4], Vec::new());
        [began.clone(), boxed(b"moov", &[sound, more])].concat()
    };
    let named = b"mdtacom.apple.quicktime.location.ISO6709".to_vec();
    let notes = boxed(b"meta", &[boxed(b"keys", &[named]), CANARY.to_vec()]);
    let (out, place) = goes_out(&whole(notes), "audio/mp4");
    assert!(place && !has(&out, CANARY));
    let cover = |place| {
        let camera = [b"Exif\0\0", &note(1, place)[..]].concat();
        let photo = [b"\xff\xd8", &segment(0xe1, &camera)[..], b"\xff\xd9"].concat();
        let data = boxed(b"data", &[vec![0; 8], photo]);
        let items = [boxed(b"covr", &[data]), b"A title".to_vec()];
        whole(boxed(b"udta", &[boxed(b"meta", &[boxed(b"ilst", &items)])]))
    };
    let (out, place) = goes_out(&cover(true), "audio/mp4");
    assert!(place && !has(&out, b"covr") && has(&out, b"A title"));
    let (out, place) = goes_out(&cover(false), "audio/mp4");
    assert!(!place && has(&out, b"covr"));
}

#[test]
fn a_film_is_one_whatever_it_is_called() {
    let (out, place) = goes_out(&film(false), "audio/mp4");
    assert!(place && !has(&out, b"canary") && has(&out, b"PICT"));
}

#[test]
fn a_heic_photo_keeps_its_picture_where_it_was() {
    let begins = boxed(b"ftyp", &[b"heic\0\0\0\0mif1heic".to_vec()]);
    let exif = [b"\0\0\0\x06Exif\0\0", &note(1, true)[..]].concat();
    let item = |id: u8, kind: &[u8; 4]| {
        boxed(
            b"infe",
            &[[&[2, 0, 0, 0, 0, id, 0, 0], &kind[..], b"\0"].concat()],
        )
    };
    let items = [item(1, b"hvc1"), item(2, b"Exif"), item(3, b"mime")];
    let meta = |at: u32| {
        let mut places = b"\x01\0\0\0\x44\0\0\x03".to_vec();
        let here = [
            (1u8, 0u8, at, 7),
            (2, 0, at + 7, exif.len() as u32),
            (3, 1, 0, 11),
        ];
        for (id, stands, from, len) in here {
            places.extend([0, id, 0, stands, 0, 0, 0, 1]);
            places.extend(words(&[from, len]));
        }
        boxed(
            b"meta",
            &[
                vec![0; 4],
                boxed(
                    b"iinf",
                    &[[&[0, 0, 0, 0, 0, 3][..], &items.concat()].concat()],
                ),
                boxed(b"iloc", &[places]),
                boxed(b"idat", &[CANARY.to_vec()]),
            ],
        )
    };
    let at = (begins.len() + meta(0).len() + 8) as u32;
    let data = boxed(b"mdat", &[b"PICTURE".to_vec(), exif.clone()]);
    let whole = [begins, meta(at), data].concat();
    let (out, place) = goes_out(&whole, "image/heic");
    assert!(place && !has(&out, CANARY) && out.len() == whole.len());
    assert!(has(&out, b"PICTURE\0\0\0\0MM\0*"));
    assert!(names_a_place(&whole[..], whole.len() as u64, "image/heic").unwrap());
}

fn element(name: &[u8], inside: &[u8]) -> Vec<u8> {
    [name, &[0x80 | inside.len() as u8], inside].concat()
}

#[test]
fn a_webm_film_loses_its_tags() {
    let track = |kind: u8| {
        element(
            b"\x16\x54\xae\x6b",
            &element(b"\xae", &element(b"\x83", &[kind])),
        )
    };
    // A cluster and a segment of which nobody knew how long they would be.
    let cluster = [b"\x1f\x43\xb6\x75\xff", &element(b"\xa3", b"picture")[..]].concat();
    let webm = |kind: u8, tags: &[u8]| {
        let segment = [track(kind), cluster.clone(), tags.to_vec()].concat();
        [
            element(matroska::BEGINS, b"webm"),
            b"\x18\x53\x80\x67\xff".to_vec(),
            segment,
        ]
        .concat()
    };
    let whole = webm(1, &element(b"\x12\x54\xc3\x67", b"LOCATION+10.00 canary"));
    let (out, place) = goes_out(&whole, "video/webm");
    assert!(place && !has(&out, b"canary") && out.len() == whole.len());
    assert!(has(&out, b"picture\xec\x01\0\0\0\0\0\0\x11\0"), "{out:x?}");
    assert_eq!(goes_out(&out, "video/webm"), (out, false));
    let notes = webm(0x21, &[]);
    assert!(matches!(
        look(&notes[..], notes.len() as u64, ""),
        Err(Unread::Unknown)
    ));
}

#[test]
fn what_cannot_be_read_is_not_taken_for_clean() {
    let unread = |of: &[u8], content_type: &str| {
        matches!(
            look(of, of.len() as u64, content_type),
            Err(Unread::Unknown)
        )
    };
    let raw = note(1, true);
    assert!(unread(&raw, "image/tiff") && unread(&raw, "application/octet-stream"));
    assert!(names_a_place(&raw[..], raw.len() as u64, "image/tiff").unwrap());
    assert!(unread(b"something", "image/jxl") && unread(b"something", "video/x-msvideo"));
    let short = [
        boxed(b"ftyp", &[b"mif3\0\0\0\0avif".to_vec()]),
        boxed(b"mini", &[raw]),
    ];
    assert!(unread(&short.concat(), "image/avif"));
    let drawn = look(&b"<svg/>"[..], 6, "image/svg+xml").unwrap();
    assert_eq!(drawn, Found::AS_IT_IS);
    let text = look(&b"Some text"[..], 9, "text/plain").unwrap();
    assert_eq!(text, Found::AS_IT_IS);
}

/// Whatever was broken on its way is refused or read, and never read past its end.
#[test]
fn a_broken_file_is_no_trouble() {
    let jpeg = [
        b"\xff\xd8".to_vec(),
        segment(0xe1, &note(6, true)),
        segment(0xda, b"scan"),
    ];
    for whole in [film(false), jpeg.concat()] {
        for at in 0..whole.len() {
            let _ = look(&whole[..at], at as u64, "video/mp4");
            for wrong in [0, 1, 0x7f, 0xff] {
                let mut whole = whole.clone();
                whole[at] = wrong;
                if let Ok(Found {
                    parts: Some(parts), ..
                }) = look(&whole[..], whole.len() as u64, "video/mp4")
                {
                    let mut out = Vec::new();
                    Bare::new(Of(&whole), parts).read_to_end(&mut out).unwrap();
                }
            }
        }
    }
}
