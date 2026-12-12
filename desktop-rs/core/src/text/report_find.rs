//! Match rendered report blocks. The empty query lists the headings in
//! document order. Matching a large code block returns a short UTF-8 excerpt.

use regex::{Regex, RegexBuilder};

pub struct ReportFind(Option<Regex>);

impl ReportFind {
    pub fn new(query: &str) -> Option<Self> {
        let text = query.trim();
        let pattern = if text.is_empty() {
            None
        } else {
            Some(
                RegexBuilder::new(&regex::escape(text))
                    .case_insensitive(true)
                    .build()
                    .ok()?,
            )
        };
        Some(Self(pattern))
    }

    /// One excerpt per ordinary block or individual line.
    pub fn excerpt(&self, level: i32, text: &str) -> Option<String> {
        let Some(pattern) = &self.0 else {
            if level <= 0 {
                return None;
            }
            let title = text.trim();
            if title.is_empty() {
                return None;
            }
            let indent = "  ".repeat(level.clamp(1, 6) as usize - 1);
            return Some(indent + &single_line(title));
        };
        let found = pattern.find(text)?;
        let start = text[..found.start()]
            .char_indices()
            .rev()
            .nth(21)
            .map_or(0, |(i, _)| i);
        let mut label = single_line(text[start..].trim_start());
        if start != 0 {
            label.insert(0, '…');
        }
        Some(label)
    }

    /// Report one position per matching rendered line. The offset is in
    /// the original UTF-8 text. A Markdown table's delimiter has no row.
    /// Returning None means that a newer query retired this scan.
    pub fn visit_lines(
        &self,
        text: &str,
        table: bool,
        mut cancelled: impl FnMut() -> bool,
        mut visit: impl FnMut(usize, usize),
    ) -> Option<usize> {
        let Some(pattern) = &self.0 else {
            return Some(0);
        };
        let mut offset = 0;
        let mut count = 0;
        for (index, raw) in text.split_inclusive('\n').enumerate() {
            if cancelled() {
                return None;
            }
            let at = offset;
            offset += raw.len();
            if table && index == 1 {
                continue;
            }
            let line = raw
                .strip_suffix("\r\n")
                .or_else(|| raw.strip_suffix('\n'))
                .unwrap_or(raw);
            if let Some(found) = pattern.find(line) {
                visit(count, at + found.start());
            }
            count += 1;
        }
        Some(count)
    }

    /// Materialize a visible result without scanning the full line again.
    pub fn line_excerpt(text: &str, at: usize) -> Option<String> {
        let before = text.get(..at)?;
        let mut start = at;
        for (offset, ch) in before.char_indices().rev().take(22) {
            if ch == '\n' {
                break;
            }
            start = offset;
        }
        let clipped = start > 0 && text.as_bytes()[start - 1] != b'\n';
        let line = text[start..].trim_start();
        let end = line
            .char_indices()
            .take(112)
            .find(|&(_, ch)| ch == '\n')
            .map_or(line.len(), |(i, _)| i);
        let mut label = single_line(line[..end].strip_suffix('\r').unwrap_or(&line[..end]));
        if clipped {
            label.insert(0, '…');
        }
        Some(label)
    }
}

fn single_line(text: &str) -> String {
    let mut chars = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c });
    let mut label = chars.by_ref().take(110).collect::<String>();
    if chars.next().is_some() {
        label.push('…');
    }
    label
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_only_lists_real_headings() {
        let query = ReportFind::new("   ").unwrap();
        assert_eq!(
            query.excerpt(2, " Data\nsize ").as_deref(),
            Some("  Data size")
        );
        assert!(query.excerpt(0, "# code").is_none());
        assert!(query.excerpt(1, " ").is_none());
    }

    #[test]
    fn a_literal_query_preserves_unicode_and_bounds_long_block_labels() {
        let doc = format!("{}\nÆØÅ.* needle{}", "漁🌒".repeat(1200), "ø".repeat(600));
        let query = ReportFind::new("æøå.*").unwrap();
        let label = query.excerpt(0, &doc).unwrap();
        assert!(label.starts_with('…') && label.ends_with('…'));
        assert!(label.contains("ÆØÅ.* needle") && !label.contains('\n'));
        assert!(label.chars().count() <= 112);
        assert!(query.excerpt(0, "ÆØÅnot a wildcard").is_none());
    }

    #[test]
    fn table_rows_skip_the_delimiter_and_keep_the_header() {
        let text = "| Å |\r\n| --- |\r\n| 🌒 |\r\n| å Å |\r\n";
        let mut hits = Vec::new();
        let query = ReportFind::new("å").unwrap();
        let count = query.visit_lines(
            text,
            true,
            || false,
            |row, at| hits.push((row, ReportFind::line_excerpt(text, at).unwrap())),
        );
        assert_eq!(count, Some(3));
        assert_eq!(hits, [(0, "| Å |".to_owned()), (2, "| å Å |".to_owned())]);
        ReportFind::new("---")
            .unwrap()
            .visit_lines(text, true, || false, |_, _| panic!())
            .unwrap();
    }

    #[test]
    fn code_counts_blank_lines_and_cancels_even_without_a_hit() {
        let query = ReportFind::new("漁").unwrap();
        let mut hits = Vec::new();
        let text = "\n🌒漁漁\n\n漁";
        let count = query.visit_lines(
            text,
            false,
            || false,
            |row, at| hits.push((row, ReportFind::line_excerpt(text, at).unwrap())),
        );
        assert_eq!(count, Some(4));
        assert_eq!(hits, [(1, "🌒漁漁".to_owned()), (3, "漁".to_owned())]);
        let mut checks = 0;
        assert_eq!(
            query.visit_lines(
                "x\ny\n漁",
                false,
                || {
                    checks += 1;
                    checks == 2
                },
                |_, _| panic!()
            ),
            None
        );
    }

    #[test]
    fn repeated_matches_do_not_require_allocating_an_excerpt_for_every_line() {
        let query = ReportFind::new("x").unwrap();
        let text = "xxxxxxxxxx\n".repeat(100_000);
        let mut last = (0, 0);
        let count = query.visit_lines(&text, false, || false, |line, offset| last = (line, offset));
        assert_eq!(count, Some(100_000));
        assert_eq!(last, (99_999, 99_999 * 11));
        assert_eq!(
            ReportFind::line_excerpt(&text, last.1).as_deref(),
            Some("xxxxxxxxxx")
        );
        let line = format!("{}測定{}", "🌒".repeat(80), "ț".repeat(9000));
        let full = format!("unrelated\n{line}\nnext");
        let at = full.find("測定").unwrap();
        assert_eq!(
            ReportFind::line_excerpt(&full, at),
            ReportFind::new("測定").unwrap().excerpt(0, &line)
        );
        assert!(ReportFind::line_excerpt(&full, at + 1).is_none());
    }
}
