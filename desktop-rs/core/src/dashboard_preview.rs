//! Read only enough visible dashboard text to fill its card. Copying and
//! lowercasing the entire document costs most on large embedded charts.

#[derive(Clone)]
struct Visible<'a>(&'a str);

fn starts(text: &str, prefix: &str) -> bool {
    text.as_bytes()
        .get(..prefix.len())
        .is_some_and(|bytes| bytes.eq_ignore_ascii_case(prefix.as_bytes()))
}

// Only a tag beginning with "</" can close a hidden section. Scan for
// that literal once, never lowercase the remainder for each section.
fn closing_tag(text: &str, tag: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    for (i, (at, _)) in text.match_indices('<').enumerate() {
        if bytes.get(at + 1) == Some(&b'/') && starts(&text[at..], tag) {
            return Some(at + tag.len());
        }
        if i == 7 {
            // Shift operators and unclosed opening tags can make '<' dense.
            // The slash can only follow the opening delimiter, so neither
            // search needs to allocate or inspect beyond the closing tag.
            return text[at..].match_indices('/').find_map(|(relative, _)| {
                let candidate = (at + relative).checked_sub(1)?;
                (bytes[candidate] == b'<' && starts(&text[candidate..], tag))
                    .then_some(candidate + tag.len())
            });
        }
    }
    None
}

impl Iterator for Visible<'_> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        while let Some(ch) = self.0.chars().next() {
            self.0 = &self.0[ch.len_utf8()..];
            match ch {
                '>' => continue,
                '<' => {
                    let closing = if starts(self.0, "script") {
                        Some("</script>")
                    } else if starts(self.0, "style") {
                        Some("</style>")
                    } else {
                        None
                    };
                    let end = if let Some(closing) = closing {
                        closing_tag(self.0, closing)
                    } else {
                        self.0.find('>').map(|at| at + 1)
                    };
                    self.0 = end.map_or("", |end| &self.0[end..]);
                    return Some(' ');
                }
                _ => return Some(ch),
            }
        }
        None
    }
}

impl Visible<'_> {
    fn consume(&mut self, word: &str) -> bool {
        let mut look = self.clone();
        if !word.chars().all(|c| look.next() == Some(c)) {
            return false;
        }
        *self = look;
        true
    }

    fn entity(&mut self) -> char {
        // Preserve the original replacement order. An encoded ampersand can
        // introduce lt, gt or quot, but never a second amp or nbsp.
        if self.consume("nbsp;") {
            return ' ';
        }
        self.consume("amp;");
        if self.consume("lt;") {
            '<'
        } else if self.consume("gt;") {
            '>'
        } else if self.consume("quot;") {
            '"'
        } else {
            '&'
        }
    }
}

/// A normalized text excerpt without scripts, styles or markup. The ellipsis
/// appears only when another non-whitespace character would exceed the limit.
pub fn html_text_preview(html: &str, max_chars: usize) -> String {
    let mut text = Visible(html);
    let mut out = String::with_capacity(html.len().min(max_chars).min(4096));
    let mut remaining = max_chars;
    let mut spaced = false;
    while let Some(mut ch) = text.next() {
        if ch == '&' {
            ch = text.entity();
        }
        if ch.is_whitespace() {
            spaced = !out.is_empty();
            continue;
        }
        let need = 1 + usize::from(spaced);
        if remaining < need {
            out.push('…');
            break;
        }
        remaining -= need;
        if spaced {
            out.push(' ');
        }
        spaced = false;
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_script_markers_skip_a_long_suffix_only_once() {
        let prefix = "<script>/* <<<<<<<< */</ScRiPt>".repeat(1000);
        let html = format!("{prefix}<h1>Visible</h1><style>{}</style>", "x".repeat(1 << 20));
        assert_eq!(html_text_preview(&html, 600), "Visible");
    }

    #[test]
    fn respects_utf8_boundaries_and_whitespace_at_the_cut() {
        let html = " <h1>🦀ö</h1>\n<strong>本</strong> ";
        assert_eq!(html_text_preview(html, 0), "…");
        assert_eq!(html_text_preview(html, 1), "🦀…");
        assert_eq!(html_text_preview(html, 3), "🦀ö…");
        assert_eq!(html_text_preview(html, 4), "🦀ö 本");
        assert_eq!(html_text_preview(" <b>x</b> \n&nbsp;", 1), "x");
        assert_eq!(html_text_preview(" <b> </b> ", 0), "");
    }

    #[test]
    fn skips_mixed_case_scripts_and_decodes_entities_once_in_order() {
        let html = "left<scRipt>html <x> 🦀</sCript><Style>bad</STYLE>right<style>unfinished";
        assert_eq!(html_text_preview(html, 128), "left right");
        let escapes = "&amp;lt;&amp;gt;&amp;quot;&amp;nbsp;&amp;amp; &am>p;";
        assert_eq!(html_text_preview(escapes, 128), "<>\"&nbsp;&amp; &");
    }
}
