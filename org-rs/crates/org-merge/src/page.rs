//! Whether a page that was put together from two is still one.

/// Elements that never hold anything.
const EMPTY: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];
/// Elements that end where the next one begins. Many pages never close them.
const LEFT_OPEN: [&str; 21] = [
    "body", "caption", "colgroup", "dd", "dt", "head", "html", "li", "optgroup", "option", "p",
    "rb", "rp", "rt", "rtc", "tbody", "td", "tfoot", "th", "thead", "tr",
];
/// Elements that hold nothing but text, whatever it looks like.
const TEXT: [&str; 4] = ["script", "style", "textarea", "title"];

/// Whether all that is opened in a page is closed again, in the order that this takes.
pub fn is_whole(page: &str) -> bool {
    let mut open: Vec<String> = Vec::new();
    let mut rest = page;
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        if let Some(remark) = rest.strip_prefix("<!--") {
            let Some(end) = remark.find("-->") else {
                return false;
            };
            rest = &remark[end..];
            continue;
        }
        let closes = rest[1..].starts_with('/');
        let name = name_at(&rest[1 + usize::from(closes)..]);
        if name.is_empty() {
            rest = &rest[1..];
            continue;
        }
        let Some(end) = end_of_tag(rest) else {
            return false;
        };
        let is_closed = rest[..end].ends_with("/>");
        rest = &rest[end..];
        if EMPTY.contains(&name.as_str()) || LEFT_OPEN.contains(&name.as_str()) {
            continue;
        }
        if closes {
            if open.pop() != Some(name) {
                return false;
            }
        } else if !is_closed {
            if TEXT.contains(&name.as_str()) {
                let Some(end) = closed_at(rest, &name) else {
                    return false;
                };
                rest = &rest[end..];
            }
            open.push(name);
        }
    }
    open.is_empty()
}

/// Where the text of an element of this name ends.
fn closed_at(text: &str, name: &str) -> Option<usize> {
    let mut ends = text.match_indices("</").map(|(at, _)| at);
    ends.find(|at| {
        let from = at + 2;
        let named = text.get(from..from + name.len());
        named.is_some_and(|named| named.eq_ignore_ascii_case(name))
    })
}

fn name_at(text: &str) -> String {
    let of_name = |ch: char| ch.is_ascii_alphanumeric() || ch == '-';
    let name = &text[..text.find(|ch| !of_name(ch)).unwrap_or(text.len())];
    if name.starts_with(|ch: char| ch.is_ascii_alphabetic()) {
        name.to_ascii_lowercase()
    } else {
        String::new()
    }
}

/// Where a tag ends. A `>` between quotes is part of a value.
fn end_of_tag(text: &str) -> Option<usize> {
    let mut within = None;
    for (at, ch) in text.char_indices() {
        match (within, ch) {
            (None, '>') => return Some(at + 1),
            (None, '"' | '\'') => within = Some(ch),
            (Some(quote), ch) if ch == quote => within = None,
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_whole_when_all_that_it_opens_is_closed() {
        for whole in [
            "",
            "plain, 1 < 2 and <3",
            "<!doctype html><html><body><p>One<p>Two<br><img src='a>b'></body></html>",
            "<div><span>a</span></div><!-- <div> -->",
            "<script>if (a < b) { say('<div>') }</script>",
            "<table><tr><td>1<td>2<tr><td>3</table><svg><path d=''/></svg>",
            "<DIV></div>",
        ] {
            assert!(is_whole(whole), "{whole}");
        }
        for apart in [
            "<div>",
            "</div>",
            "<div><b></div></b>",
            "<!-- a",
            "<script>a",
            "<div class='",
        ] {
            assert!(!is_whole(apart), "{apart}");
        }
    }
}
