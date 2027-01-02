//! Whether subtitles say where a film was taken. Some cameras, most of all those that fly, write
//! their position from second to second as a line under the picture.

/// What stands before a number that is a place.
const NAMES: [&[u8]; 6] = [b"latitude", b"longitude", b"lat", b"lng", b"lon", b"gps"];
/// So many bytes at most stand between such a name and its number, or between two of a pair.
const BETWEEN: usize = 12;
/// A camera writes a place with at least so many digits behind the point: ten meters.
const EXACT: usize = 4;
/// North, south, east and west, as they stand beside a number. In some languages O is one of them.
const SKY: &[u8] = b"nsewo";

/// Whether these bytes of a subtitle name a place: by its name and a number, as a pair of exact
/// numbers, in degrees and minutes, or as a receiver writes it. Ordinary speech has none of them.
pub(super) fn name_a_place(said: &[u8]) -> bool {
    // Some are written with two bytes to a letter. What is between them is of no meaning here.
    let said = said.iter().filter(|byte| **byte != 0);
    let said: Vec<u8> = said.map(u8::to_ascii_lowercase).collect();
    (0..said.len()).any(|at| {
        let (before, here) = said.split_at(at);
        // N59.91390 begins behind its letter.
        let before = match before {
            [rest @ .., letter] if SKY.contains(letter) && digits(here) > 0 => rest,
            before => before,
        };
        let begins = !before.last().is_some_and(u8::is_ascii_alphanumeric);
        begins && (named(here) || a_pair(here) || in_degrees(here) || received(here))
    })
}

fn digits(said: &[u8]) -> usize {
    said.iter().take_while(|byte| byte.is_ascii_digit()).count()
}

/// The first digit that stands close behind, with no other word before it than a letter of [`SKY`].
fn close(said: &[u8]) -> Option<&[u8]> {
    for at in 0..said.len().min(BETWEEN) {
        let (here, next) = (said[at], said.get(at + 1));
        if here.is_ascii_digit() {
            return Some(&said[at..]);
        }
        let word = next.is_some_and(u8::is_ascii_alphabetic);
        if here.is_ascii_alphabetic() && (word || !SKY.contains(&here)) {
            return None;
        }
    }
    None
}

fn named(said: &[u8]) -> bool {
    NAMES
        .iter()
        .filter_map(|name| said.strip_prefix(*name))
        .filter_map(|rest| close(rest).map(|number| (rest, number)))
        // "Lat 5" may be a word of some language. A name has a sign behind it.
        .any(|(rest, number)| {
            let sign = rest.len() - number.len();
            rest[..sign].iter().any(|byte| b":=([".contains(byte))
        })
}

/// What is behind a number as exact as a place is written.
fn exact(said: &[u8]) -> Option<&[u8]> {
    let whole = digits(said);
    let rest = said.get(whole..)?.strip_prefix(b".")?;
    let fine = digits(rest);
    ((1..=3).contains(&whole) && fine >= EXACT).then(|| &rest[fine..])
}

fn a_pair(said: &[u8]) -> bool {
    exact(said).and_then(close).and_then(exact).is_some()
}

/// As 5954.834,N, in the sentences of a receiver: degrees and minutes in one number.
fn received(said: &[u8]) -> bool {
    let whole = digits(said);
    let rest = said.get(whole..).and_then(|rest| rest.strip_prefix(b"."));
    let Some(rest) = rest.filter(|_| (3..=5).contains(&whole)) else {
        return false;
    };
    let fine = digits(rest);
    fine >= 2 && matches!(&rest[fine..], [b',', letter, b',', ..] if SKY.contains(letter))
}

/// As 22°32'35".
fn in_degrees(said: &[u8]) -> bool {
    let whole = digits(said);
    let rest = said.get(whole..).unwrap_or_default();
    let rest = rest.strip_prefix("°".as_bytes());
    let Some(rest) = rest.filter(|_| (1..=3).contains(&whole)) else {
        return false;
    };
    let rest = rest.trim_ascii_start();
    let minutes = digits(rest);
    let sign = rest.get(minutes..).unwrap_or_default();
    minutes > 0
        && ["'", "′", "’", "."]
            .iter()
            .any(|one| sign.starts_with(one.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::name_a_place;

    #[test]
    fn a_line_of_a_cameras_is_told_from_what_people_say() {
        for line in [
            "HOME(013.3777,52.5163) 2027.01.01 12:00:00\nGPS(013.3777,52.5163,15)",
            "F/2.8, SS 100, GPS (13.3777, 52.5163, 15), D 5.0m",
            "[iso : 100] [latitude: 52.5163] [longitude: 13.3777]",
            "lat=52.5 lon=13.4",
            "-52.51630 / +13.37770",
            "52°30'58\"N 13°22'39\"E",
            "52° 30.97′ N",
            "N 52.51630 E 13.37770",
            "52.51630N 13.37770E",
            "N:52.51630 E:13.37770",
            "N52.51630,E13.37770",
            "S52°30'58\" W13°22'39\"",
            "Lat: N 52.5",
            "$GPRMC,081836,A,5230.978,N,01322.662,E",
            "$GNGGA,081836.00,5230.97800,N,01322.66200,E,1,08,0.9,35.0,M",
        ] {
            assert!(name_a_place(line.as_bytes()), "{line}");
            let wide: Vec<u8> = line.encode_utf16().flat_map(u16::to_be_bytes).collect();
            let plain = line.is_ascii();
            assert!(!plain || name_a_place(&wide), "{line}");
        }
        for line in [
            "",
            "Check the GPS. We have 20 minutes.",
            "Han er lat. 5 av dem er det ikke.",
            "It is 20° outside, and 3.14159 is pi.",
            "Flat: 12. Salon: 4.",
            "00:01:02.500 --> 00:01:04.000",
            "1.5 million, 2.25 percent",
            "3.14159 is not 2.71828",
            "$GPRMC,081836,V,,,,,,,010127",
            "He won 1000.50, so what?",
        ] {
            assert!(!name_a_place(line.as_bytes()), "{line}");
        }
    }
}
