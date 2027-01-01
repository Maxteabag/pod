//! One photo in a page, its address written in every way that a browser shows it in.

use std::io::Read as _;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::addresses::read;
use super::tests::{chunk, note, segment};
use super::{Bare, has, in_text};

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

/// The text as it goes out, and how many of its pictures could not be looked through.
fn goes_out(text: &str) -> (String, usize) {
    let found = in_text(text);
    let unchecked = found.unchecked.len();
    let Some(parts) = found.parts else {
        return (text.to_owned(), unchecked);
    };
    let mut out = String::new();
    let mut bare = Bare::new(text.as_bytes(), parts);
    bare.read_to_string(&mut out).unwrap();
    (out, unchecked)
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
    let (out, unchecked) = goes_out(&page);
    assert_eq!(unchecked, 0, "not understood: {page}");
    assert!(!holds(&out, b"canary"), "the place is in {page}\n{out}");
    assert!(
        out.starts_with(before) && out.ends_with(after),
        "{page}\n{out}"
    );
    // What came out is understood, and there is nothing left to take.
    assert!(out != page, "nothing was done to {page}");
    assert_eq!(goes_out(&out), (out.clone(), 0));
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
    let (out, unchecked) = goes_out(&format!("<img srcset=\"{jpeg} 1x, {jpeg} 2x\">"));
    assert!(!holds(&out, b"canary") && out.ends_with(" 2x\">"), "{out}");
    assert_eq!((unchecked, out.matches(" 1x, ").count()), (0, 1));
    is_clean("<iframe srcdoc=\"<img src=&quot;", &jpeg, "&quot;>\">");
    is_clean("<p style=\"background: url(&quot;", &jpeg, "&quot;)\">");
    is_clean("{\"page\": \"<img src=\\\"", &jpeg, "\\\">\"}");
}

/// What cannot be understood is not taken for clean: it stays as it is, and is told.
#[test]
fn a_picture_that_is_not_understood_is_told() {
    let (placed, clean) = (encoded(&photo(true)), encoded(&photo(false)));
    for address in [
        format!("data:image/jpeg;base64,{}", placed.replace('/', "&what;")),
        format!("data:image/jpeg;base64,{}", &placed[..placed.len() - 8]),
        format!("data:;base64,{}", placed.replace('+', "-")),
        format!("data:image/new;base64,{}", encoded(&[7; 200])),
        format!("data:image/svg+xml;base64,{}", encoded(&[0xe5; 200])),
        format!("data:image/new,{}", percent(&[7; 200])),
        format!("data:image/jpeg,{}", &percent(&photo(true))[..900]),
    ] {
        for text in [
            format!("<img src=\"{address}\">"),
            format!("<img src={address}>"),
        ] {
            assert_eq!(goes_out(&text), (text.clone(), 1));
        }
        // It hides no other one.
        let page = format!("<img src=\"{address}\"><img src=\"data:image/jpeg;base64,{placed}\">");
        let (out, unchecked) = goes_out(&page);
        assert_eq!(unchecked, 1, "{page}");
        assert!(out.ends_with(&format!(",{clean}\">")), "{out}");
    }
    // Each has a word of its own, and the same one has the same.
    let word = |letter: u8| {
        let address = format!("data:image/new;base64,{}", encoded(&[letter; 200]));
        in_text(&format!("<img src=\"{address}\">")).unchecked
    };
    assert_eq!(word(7), word(7));
    assert_ne!(word(7), word(8));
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
        assert_eq!(goes_out(&text), (text.clone(), 0));
    }
}

/// The name of a file may have any sign in it, and a page need not quote it.
#[test]
fn an_address_is_one_whatever_stands_before_its_comma() {
    let written = encoded(&photo(true));
    for before in [
        "data:image/jpeg;name=IMG%20001.jpg;base64,",
        "data:image/jpeg;name=a~b(1).jpg;base64,",
        "data:image%2Fjpeg;base64,",
        "data:image/jpeg;name=&quot;a b&quot;;base64,",
        "data:image/jpeg;name=a,b.jpg;base64,",
    ] {
        let address = format!("{before}{written}");
        is_clean("<img src=", &address, ">");
        is_clean("<img src=\"", &address, "\">");
        is_clean("<p style=\"background: url(", &address, ")\">");
    }
    is_clean("show(\"data:image/jpeg;base64,\" + \"", &written, "\")");
}

/// A drawing is gone through one level deep. What lies deeper is told.
#[test]
fn what_lies_deeper_than_a_drawing_in_a_page_is_told() {
    let mut address = format!("data:image/jpeg;base64,{}", encoded(&photo(true)));
    for (level, lost) in [(0, 0), (1, 0), (2, 1), (3, 1), (9, 1)] {
        let deep = (0..level).fold(address.clone(), |inside, _| {
            format!(
                "data:image/svg+xml;base64,{}",
                encoded(drawing(&inside).as_bytes())
            )
        });
        let (out, unchecked) = goes_out(&format!("<img src=\"{deep}\">"));
        assert_eq!(unchecked, lost, "{level}");
        assert!(lost == 1 || !holds(&out, b"canary"), "{level}");
    }
    for _ in 0..3 {
        address = format!(
            "data:image/svg+xml,{}",
            percent(drawing(&address).as_bytes())
        );
    }
    assert_eq!(goes_out(&format!("<img src=\"{address}\">")).1, 1);
}

/// Where a photo ends is told by the photo: none of these is whole before its end.
#[test]
fn no_part_of_a_photo_is_taken_for_the_whole() {
    let png = [
        super::picture::PNG,
        &chunk(b"IHDR", b"head"),
        &chunk(b"IDAT", &[1; 90]),
        &chunk(b"IEND", b""),
    ];
    let webp = [b"RIFF\x5e\0\0\0WEBPVP8 \x52\0\0\0", &[1; 82][..]];
    let gif = [
        &b"GIF89a\x01\0\x01\0\x80\0\0aaabbb\x2c\0\0\0\0\x01\0\x01\0\0\x02\x52"[..],
        &[1; 82],
        b"\0\x3b",
    ];
    for (kind, whole) in [
        ("image/jpeg", photo(true)),
        ("image/png", png.concat()),
        ("image/webp", webp.concat()),
        ("image/gif", gif.concat()),
    ] {
        let is_read = |end: usize| read(&whole[..end], kind).is_some();
        assert!(is_read(whole.len()), "{kind}");
        let part = (3..whole.len() - 1).find(|end| is_read(*end));
        assert_eq!(part, None, "{kind} of {}", whole.len());
    }
}

/// The work grows with the text and not with what it says, and no text fills a stack.
#[test]
fn no_text_takes_long_or_goes_deep() {
    const SIZE: usize = 200_000;
    let photo = encoded(&photo(true));
    let mut texts: Vec<String> = [
        "data:,",
        "data:text/plain,",
        "data:,%41",
        "data:image/svg+xml,",
        "data:image/svg+xml,%3C",
        "data:image/svg+xml,%41 ",
        "data:image/svg+xml;base64,",
        "data:image/svg+xml;base64,QUFB\n",
        "data:image/jpeg;base64,",
        "data:image/jpeg;base64,/9j/\n",
        "data:image/jpeg,%FF%D8%FF ",
        "<data:",
        "<data:,%41",
        "\"data:",
        "&quot;data:,%41'data:,",
        "&amp;",
        "&amp;amp;data:,",
        "\\",
        "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkS\n",
        "data:,%25%32%35",
        "%",
        "<b>",
        "data:image/",
    ]
    .iter()
    .flat_map(|one| {
        let many = one.repeat(SIZE / one.len());
        [
            format!("<img src=\"{many}\">"),
            format!("<img srcset='{many}"),
            many,
        ]
    })
    .collect();
    texts.push(format!("data:image/jpeg;base64,{photo} 1x, ").repeat(SIZE / photo.len()));
    texts.push(format!("{photo}\n").repeat(SIZE / photo.len()));
    texts.push(format!("{}\n", &photo[..76]).repeat(SIZE / 76));
    let nested = (0..12).fold("data:,a".to_owned(), |inside, _| {
        format!(
            "data:,{}",
            percent(inside.as_bytes()).replace("%25", "%2525")
        )
        .chars()
        .take(SIZE)
        .collect()
    });
    texts.push(nested);
    for text in texts {
        let said: String = text.chars().take(60).collect();
        let (told, hear) = std::sync::mpsc::channel();
        // So small a stack has the thread that this runs on in a Host.
        let small = std::thread::Builder::new().stack_size(512 * 1024);
        small
            .spawn(move || told.send(in_text(&text).unchecked.len()))
            .unwrap();
        let heard = hear.recv_timeout(std::time::Duration::from_secs(20));
        assert!(heard.is_ok(), "no end of: {said}");
    }
}
