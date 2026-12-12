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

    /// One result per rendered block, even when the word occurs many times.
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
}
