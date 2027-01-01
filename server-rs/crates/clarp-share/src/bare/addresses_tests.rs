//! One photo in a page, its address written in every way that a browser shows it in.

use std::io::Read as _;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::tests::{note, segment};
use super::{Bare, Unread, has, in_text};

/// A photo with the place it was taken at, and without.
fn photo(placed: bool) -> Vec<u8> {
    let camera = [b"Exif\0\0", &note(1, true)[..], b"canary"].concat();
    let notes = if placed {
        segment(0xe1, &camera)
    } else {
        Vec::new()
    };
    let table: Vec<u8> = (0..=255).collect();
    [b"\xff\xd8", &notes[..], &segment(0xdb, &table), b"\xff\xd9"].concat()
}

fn encoded(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// Every byte with a `%`, as a page may write a file without base64.
fn percent(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("%{byte:02X}")).collect()
}

fn goes_out(text: &str) -> Result<String, Unread> {
    let Some(parts) = in_text(text)? else {
        return Ok(text.to_owned());
    };
    let mut out = String::new();
    Bare::new(text.as_bytes(), parts).read_to_string(&mut out)?;
    Ok(out)
}

/// Everything that is written in there, taken out of its base64 down to the last photo.
fn holds(text: &str, words: &[u8]) -> bool {
    has(text.as_bytes(), words)
        || text
            .split(|ch: char| !ch.is_ascii_alphanumeric() && !"+/=".contains(ch))
            .any(|word| {
                let inside = STANDARD.decode(word).unwrap_or_default();
                has(&inside, words)
                    || str::from_utf8(&inside)
                        .is_ok_and(|text| text.len() > 99 && holds(text, words))
            })
}

fn in_lines(written: &str, by: &str) -> String {
    let lines = written.as_bytes().chunks(76).map(String::from_utf8_lossy);
    lines.collect::<Vec<_>>().join(by)
}

/// Ways to write the address of this photo. A browser shows the picture in each of them.
fn ways(photo: &[u8]) -> Vec<String> {
    let plain = encoded(photo);
    let entities = |slash: &str, plus: &str, equals: &str| {
        plain
            .replace('/', slash)
            .replace('+', plus)
            .replace('=', equals)
    };
    let jpeg = |content: &str| format!("data:image/jpeg;base64,{content}");
    let mut ways = vec![
        jpeg(&plain),
        format!("DATA:Image/JPEG;BASE64,{plain}"),
        format!("data:;base64,{plain}"),
        format!("data:application/octet-stream;base64,{plain}"),
        format!("data:image/jpeg;charset=utf-8;name=a.jpg;base64,{plain}"),
        // White space where a hand or a program puts it.
        format!("data:image/jpeg; base64,{plain}"),
        format!("data:image/jpeg;  base64,{plain}"),
        format!("data:image/jpeg;base64 ,{plain}"),
        format!("data:image/jpeg;base64, {plain}"),
        format!("  data:image/jpeg;base64,{plain} "),
        format!("da\nta:image/jpeg;ba\tse64,{plain}"),
        // The signs of the address in the way of a page.
        format!("data&colon;image/jpeg&semi;base64&comma;{plain}"),
        format!("data&#58;image&#x2F;jpeg&#59;base64&#44;{plain}"),
        // Letters of the photo in the way of a page, or of an address.
        jpeg(&entities("&#47;", "&#43;", "&#61;")),
        jpeg(&entities("&#x2f;", "&#x2B;", "&#x3D;")),
        jpeg(&entities("&sol;", "&plus;", "&equals;")),
        jpeg(&entities("&#x2f;", "&plus;", "&#61")),
        jpeg(&entities("%2F", "%2B", "%3D")),
        jpeg(&entities("%2f", "+", "=")),
        jpeg(&plain.replace('/', "&amp;#47;")),
        jpeg(plain.trim_end_matches('=')),
        format!("{}#x", jpeg(&plain)),
        // Without base64.
        format!("data:image/jpeg,{}", percent(photo)),
        format!("data:image/jpeg;charset=utf-8,{}", percent(photo)),
        format!("data:,{}", percent(photo)),
        // As a script writes it.
        format!("data:image\\/jpeg;base64,{}", plain.replace('/', "\\/")),
        jpeg(&plain.replace('/', "\\x2F")),
        jpeg(&plain.replace('/', "\\u002f")),
    ];
    for by in [
        "\n",
        "\r\n",
        "\r",
        "\n   ",
        " ",
        "\t",
        "\x0c",
        "\n\n",
        "&#10;",
        "&#010;",
        "&#x0A;",
        "&#xA;",
        "&#13;&#10;",
        "&#32;",
        "&#9;",
        "&Tab;",
        "&NewLine;",
        "%0A",
        "%0D%0A",
        "%20",
        "\\\n",
        "\\\r\n",
    ] {
        ways.push(jpeg(&in_lines(&plain, by)));
    }
    // Lines of different lengths.
    let (first, rest) = plain.split_at(40);
    ways.push(jpeg(&format!("{first}\n{}", in_lines(rest, "\n"))));
    ways
}

/// The ways of a style, which a page does not have.
fn ways_of_a_style(photo: &[u8]) -> Vec<String> {
    let plain = encoded(photo);
    vec![
        format!("data:image/jpeg;base64\\2c {plain}"),
        format!("data:image/jpeg\\3b base64\\00002c {plain}"),
        format!(
            "\\64 ata\\3a image/jpeg;base64,{}",
            plain.replace('/', "\\2f ")
        ),
    ]
}

fn drawing(address: &str) -> String {
    format!("<svg xmlns='http://www.w3.org/2000/svg'><image href='{address}'/></svg>")
}

/// Ways to write a drawing that shows what stands at this address.
fn ways_of_a_drawing(address: &str) -> Vec<String> {
    let drawing = drawing(address);
    let most = drawing
        .replace('%', "%25")
        .replace('<', "%3C")
        .replace('>', "%3E");
    vec![
        format!("data:image/svg+xml;base64,{}", encoded(drawing.as_bytes())),
        format!(
            "data:image/svg+xml;base64,{}",
            in_lines(&encoded(drawing.as_bytes()), "\n")
        ),
        format!("data:image/svg+xml,{}", percent(drawing.as_bytes())),
        format!("data:image/svg+xml;utf8,{}", most.replace('#', "%23")),
        format!(
            "data:image/svg+xml;charset=utf-8,{}",
            most.replace('&', "%26")
                .replace('#', "%23")
                .replace(';', "%3B")
                .replace(',', "%2C")
        ),
    ]
}

/// The photo is in it and its place is not, and the rest of the page is as it was.
fn is_clean(before: &str, address: &str, after: &str) {
    let page = format!("{before}{address}{after}");
    let out = goes_out(&page).unwrap_or_else(|_| panic!("refused: {page}"));
    assert!(!holds(&out, b"canary"), "the place is in {page}\n{out}");
    assert!(
        out.starts_with(before) && out.ends_with(after),
        "{page}\n{out}"
    );
    // What came out is understood, and there is nothing left to take.
    assert!(out != page, "nothing was done to {page}");
    assert_eq!(goes_out(&out).unwrap(), out);
    let table: Vec<u8> = (0..=255).collect();
    assert!(holds(&out, &table), "the picture is gone from {out}");
}

#[test]
fn a_photo_loses_its_place_however_its_address_is_written() {
    let photo = photo(true);
    for address in ways(&photo) {
        is_clean(
            "<p>One</p><img src=\"",
            &address,
            "\" alt=\"\"><p>data: two, three</p>",
        );
        is_clean("<img src='", &address, "'>");
    }
    for address in ways_of_a_style(&photo) {
        is_clean("<style>p { background: url(\"", &address, "\") }</style>");
    }
}

#[test]
fn a_photo_in_a_drawing_loses_its_place_however_both_are_written() {
    let photo = photo(true);
    for address in ways(&photo).into_iter().filter(|way| !way.contains('\\')) {
        for address in ways_of_a_drawing(&address) {
            is_clean("<img src=\"", &address, "\">");
        }
    }
}

/// Where no quote says how far it goes.
#[test]
fn an_address_without_quotes_ends_where_the_page_goes_on() {
    let written = encoded(&photo(true));
    let jpeg = format!("data:image/jpeg;base64,{written}");
    is_clean("![](", &jpeg, ") and more");
    is_clean("<style>p { background: url(", &jpeg, ") }</style>");
    is_clean("<img src=", &jpeg, " alt=One>");
    is_clean("<img src=", &jpeg, ">");
    is_clean("![](<", &jpeg, ">) and more");
    is_clean("", &jpeg, "\nHello");
    let many = format!("data:image/jpeg;base64,{}", in_lines(&written, "\n"));
    is_clean("", &many, "\n\nAnd more");
    is_clean("", &many, ") and more");
    is_clean(
        "![](",
        &format!("data:image/jpeg,{}", percent(&photo(true))),
        ") and more",
    );
    // Two in one pair of quotes, and a page within a page.
    let out = goes_out(&format!("<img srcset=\"{jpeg} 1x, {jpeg} 2x\">")).unwrap();
    assert!(!holds(&out, b"canary") && out.ends_with(" 2x\">"), "{out}");
    is_clean("<iframe srcdoc=\"<img src=&quot;", &jpeg, "&quot;>\">");
    is_clean("<p style=\"background: url(&quot;", &jpeg, "&quot;)\">");
    is_clean("{\"page\": \"<img src=\\\"", &jpeg, "\\\">\"}");
}

/// What cannot be understood is not taken for clean, and its sender is told.
#[test]
fn a_picture_that_is_not_understood_is_not_sent() {
    let (placed, clean) = (encoded(&photo(true)), encoded(&photo(false)));
    for address in [
        format!("data:image/jpeg;base64,!{placed}"),
        format!("data:image/jpeg;base64,{}", placed.replace('/', "&what;")),
        format!("data:image/jpeg;base64,{}", &placed[..placed.len() - 8]),
        format!("data:;base64,{}", placed.replace('+', "-")),
        format!("data:image/new;base64,{}", encoded(&[7; 200])),
        format!("data:image/svg+xml;base64,{}", encoded(&[0xe5; 200])),
    ] {
        let said = goes_out(&format!("<img src=\"{address}\">"));
        assert!(matches!(said, Err(Unread::Unknown)), "{address}: {said:?}");
    }
    // These have nothing to give away, and stay letter for letter.
    for text in [
        format!("<img src=\"data:image/jpeg;base64,{clean}\">"),
        format!("<img src=\"data:image/jpeg; base64, {clean}\">"),
        "Write `data:image/png;base64,iVBORw0KGgoAAAANSUhEUg...` there.".to_owned(),
        "<img src=\"data:image/jpeg;base64,\">".to_owned(),
        "<img src=\"data:image/svg+xml,%3Csvg/%3E\">".to_owned(),
        "url(data:font/woff2;base64,d09GMgABAAAAA)".to_owned(),
        "data:text/plain;base64,QQ== and \"data: one, two\" and metadata: three, \\ & four"
            .to_owned(),
        "{\"data\": \"a, b\", \"more\": \"data:x\"}".to_owned(),
        "Ædata:,å &#xffffffff; \\d83d, d&amp".to_owned(),
    ] {
        assert_eq!(goes_out(&text).unwrap(), text);
    }
}
