//! The pictures an artifact names in its text, as `![Plan](/v1/media/{id})`.

use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// A piece of an artifact's Markdown, in reading order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrgTextPart {
    Text(String),
    Picture { alt: String, media_id: String },
}

/// Takes the pictures the organization keeps out of `markdown`. None when it
/// names none of them. One from anywhere else stays text: asking for it would
/// tell its server who reads the artifact. So does one inside a link.
pub fn split_pictures(markdown: &str) -> Option<Vec<OrgTextPart>> {
    if !markdown.contains(MEDIA) {
        return None;
    }
    let mut parts = Vec::new();
    let mut from = 0;
    let mut links = 0;
    // A list item whose first word may be a picture: its bullet goes with it.
    let mut item = None;
    let mut open: Option<(Range<usize>, String, String)> = None;
    for (event, range) in Parser::new_ext(markdown, Options::empty()).into_offset_iter() {
        let bullet = item.take();
        match event {
            Event::Start(Tag::Item) => item = Some(range.start),
            Event::Start(Tag::Paragraph) => item = bullet,
            Event::Start(Tag::Link { .. }) => links += 1,
            Event::End(TagEnd::Link) => links -= 1,
            Event::Start(Tag::Image { dest_url, .. }) if links == 0 && open.is_none() => {
                let place = bullet.unwrap_or(range.start)..range.end;
                open = media_id(&dest_url).map(|id| (place, String::new(), id.to_owned()));
            }
            Event::Text(text) | Event::Code(text) => {
                if let Some((_, alt, _)) = &mut open {
                    alt.push_str(&text);
                }
            }
            Event::End(TagEnd::Image) => {
                if let Some((place, alt, media_id)) = open.take_if(|(place, ..)| place.end == range.end) {
                    parts.extend(text(&markdown[from..place.start]));
                    parts.push(OrgTextPart::Picture { alt, media_id });
                    from = place.end;
                }
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        return None;
    }
    parts.extend(text(&markdown[from..]));
    Some(parts)
}

const MEDIA: &str = "/v1/media/";

/// The file that an artifact names by its path in the organization.
pub fn media_id(address: &str) -> Option<&str> {
    let id = address.strip_prefix(MEDIA)?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))).then_some(id)
}

fn text(piece: &str) -> Option<OrgTextPart> {
    let piece = piece.trim();
    (!piece.is_empty()).then(|| OrgTextPart::Text(piece.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> OrgTextPart {
        OrgTextPart::Text(text.into())
    }

    fn picture(alt: &str, media_id: &str) -> OrgTextPart {
        OrgTextPart::Picture { alt: alt.into(), media_id: media_id.into() }
    }

    #[test]
    fn a_picture_is_taken_out_where_it_stands() {
        for (markdown, parts) in [
            ("![Plan](/v1/media/med_1)", vec![picture("Plan", "med_1")]),
            ("Before\n\n![Plan](/v1/media/med_1)\n\nAfter", vec![text("Before"), picture("Plan", "med_1"), text("After")]),
            ("The *plan*:\n![Plan](/v1/media/med_1)\nas **built**", vec![text("The *plan*:"), picture("Plan", "med_1"), text("as **built**")]),
            ("See ![A](/v1/media/a) and ![B](/v1/media/b).", vec![text("See"), picture("A", "a"), text("and"), picture("B", "b"), text(".")]),
            ("![Plan `B`](/v1/media/med-1 \"Title\")", vec![picture("Plan B", "med-1")]),
            ("- ![A](/v1/media/a)\n- ![B](/v1/media/b) here\n- last", vec![picture("A", "a"), picture("B", "b"), text("here\n- last")]),
            ("1. ![A](/v1/media/a)\n\n2. next", vec![picture("A", "a"), text("2. next")]),
            ("- a chart: ![A](/v1/media/a)", vec![text("- a chart:"), picture("A", "a")]),
            ("Høyde ![Æ](/v1/media/a) målt", vec![text("Høyde"), picture("Æ", "a"), text("målt")]),
        ] {
            assert_eq!(split_pictures(markdown), Some(parts), "{markdown}");
        }
    }

    #[test]
    fn what_is_not_a_picture_of_the_organization_stays_text() {
        for markdown in [
            "",
            "Only words",
            "![Plan](https://elsewhere.example.test/v1/media/med_1)",
            "![Plan](/media/med_1)",
            "![Plan](/v1/media/)",
            "![Plan](/v1/media/../me)",
            "![Plan](/v1/media/med_1?size=2)",
            "[Plan](/v1/media/med_1)",
            "`![Plan](/v1/media/med_1)`",
            "[![Plan](/v1/media/med_1)](https://elsewhere.example.test)",
        ] {
            assert_eq!(split_pictures(markdown), None, "{markdown}");
        }
        let mixed = "![Far](https://elsewhere.example.test/a.png) ![Near](/v1/media/a)";
        let far = text("![Far](https://elsewhere.example.test/a.png)");
        assert_eq!(split_pictures(mixed), Some(vec![far, picture("Near", "a")]));
        let nested = "![Plan ![inner](/v1/media/b)](/v1/media/a)";
        assert_eq!(split_pictures(nested), Some(vec![picture("Plan inner", "a")]));
    }
}
