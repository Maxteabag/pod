//! Whether a page that was put together from two is still one.

/// Elements that never hold anything.
const ALONE: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];
/// Elements that end where the next one begins: many pages never close them.
const LOOSE: [&str; 20] = [
    "body", "caption", "colgroup", "dd", "dt", "head", "html", "li", "optgroup", "option", "p",
    "rb", "rp", "rt", "rtc", "tbody", "td", "tfoot", "th", "thead",
];
/// Elements that hold text alone, whatever it looks like.
const TEXT_ALONE: [&str; 4] = ["script", "style", "textarea", "title"];

/// Whether everything that is opened in a page is closed again, in the order that takes.
pub(super) fn nests(page: &str) -> bool {
    let mut open: Vec<String> = Vec::new();
    let mut rest = page;
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        if let Some(remark) = rest.strip_prefix("<!--") {
            let Some(end) = remark.find("-->") else {
                return false;
            };
            rest = &remark[end + 3..];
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
        let closes_itself = rest[..end].ends_with("/>");
        rest = &rest[end..];
        let known = name.as_str();
        if ALONE.contains(&known) || LOOSE.contains(&known) || known == "tr" {
            continue;
        }
        if closes {
            if open.pop().as_deref() != Some(known) {
                return false;
            }
        } else if TEXT_ALONE.contains(&known) && !closes_itself {
            let Some(end) = closed_at(rest, known) else {
                return false;
            };
            rest = &rest[end..];
            open.push(name);
        } else if !closes_itself {
            open.push(name);
        }
    }
    open.is_empty()
}

/// Where the element of this name that holds text alone is closed.
fn closed_at(text: &str, name: &str) -> Option<usize> {
    let mut ends = text.match_indices("</").map(|(at, _)| at);
    ends.find(|at| {
        let from = at + 2;
        let named = text.get(from..from + name.len());
        named.is_some_and(|named| named.eq_ignore_ascii_case(name))
    })
}

fn name_at(text: &str) -> String {
    let named = |ch: &char| ch.is_ascii_alphanumeric() || *ch == '-';
    let name: String = text.chars().take_while(named).collect();
    match name.starts_with(|ch: char| ch.is_ascii_alphabetic()) {
        true => name.to_ascii_lowercase(),
        false => String::new(),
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
    use super::nests;

    #[test]
    fn a_page_is_whole_when_everything_it_opens_is_closed() {
        for whole in [
            "",
            "plain, 1 < 2",
            "<!doctype html><html><body><p>One<p>Two<br><img src='a>b'></body></html>",
            "<div><span>a</span></div><!-- <div> -->",
            "<script>if (a < b) { say('<div>') }</script>",
            "<table><tr><td>1<td>2<tr><td>3</table><svg><path d=''/></svg>",
            "<DIV></div>",
        ] {
            assert!(nests(whole), "{whole}");
        }
        for apart in [
            "<div>",
            "</div>",
            "<div><b></div></b>",
            "<!-- a",
            "<script>a",
            "<div class='",
        ] {
            assert!(!nests(apart), "{apart}");
        }
    }
}
