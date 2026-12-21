//! Classify a small set of lexical spans in tagged code. The source remains
//! authoritative for text layout, selection, search and copying.
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    Keyword,
    Literal,
    Comment,
}

fn quoted(src: &str, delimiter: &str) -> Option<usize> {
    let mut rest = src.strip_prefix(delimiter)?;
    loop {
        if rest.starts_with(delimiter) {
            return Some(src.len() - rest.len() + delimiter.len());
        }
        rest = rest.strip_prefix('\\').unwrap_or(rest);
        rest = rest.get(rest.chars().next()?.len_utf8()..)?;
    }
}

fn block_comment(src: &str, nested: bool) -> Option<usize> {
    let mut depth = 1;
    let mut rest = src.strip_prefix("/*")?;
    while let Some(at) = rest.find(['/', '*']) {
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix("*/") {
            depth -= 1;
            if depth == 0 {
                return Some(src.len() - after.len());
            }
            rest = after;
        } else if nested && rest.starts_with("/*") {
            depth += 1;
            rest = &rest[2..];
        } else {
            rest = &rest[1..];
        }
    }
    None
}

pub(super) fn tokens(language: &str, code: &str) -> Option<Vec<(Range<usize>, Role)>> {
    use Role::*;
    // Only the optional decoration is budgeted. The native input always
    // keeps the entire source, including very large or dense pasted files.
    if code.len() > 16 * 1024 {
        return None;
    }
    // Sorted for lookup without allocating a set on every repaint.
    let keywords: &[&str] = match language {
        "Python" => &[
            "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
            "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
            "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise",
            "return", "try", "while", "with", "yield",
        ],
        "Rust" => &[
            "Self", "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else",
            "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match",
            "mod", "move", "mut", "pub", "ref", "return", "self", "static", "struct", "super",
            "trait", "true", "type", "unsafe", "use", "where", "while",
        ],
        "JavaScript" | "TypeScript" => &[
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "debugger",
            "default",
            "delete",
            "do",
            "else",
            "enum",
            "export",
            "extends",
            "false",
            "finally",
            "for",
            "function",
            "if",
            "import",
            "in",
            "instanceof",
            "let",
            "new",
            "null",
            "return",
            "super",
            "switch",
            "this",
            "throw",
            "true",
            "try",
            "typeof",
            "var",
            "void",
            "while",
            "with",
            "yield",
        ],
        "JSON" | "JSON Lines" => &["false", "null", "true"],
        _ => return None,
    };
    let python = language == "Python";
    let rust = language == "Rust";
    let js = matches!(language, "JavaScript" | "TypeScript");
    let mut spans = Vec::new();
    let mut at = 0;
    while at < code.len() {
        let rest = &code[at..];
        let first = rest.chars().next()?;
        let (len, role) = if (python && first == '#') || ((rust || js) && rest.starts_with("//")) {
            (rest.find(['\r', '\n']).unwrap_or(rest.len()), Comment)
        } else if (rust || js) && rest.starts_with("/*") {
            (block_comment(rest, rust)?, Comment)
        } else if rust && first == 'r' && rest[1..].trim_start_matches('#').starts_with('"') {
            let hashes = rest[1..].bytes().take_while(|&c| c == b'#').count();
            let start = 2 + hashes;
            let end = &rest[1..start - 1];
            let close = format!("\"{end}");
            (start + rest[start..].find(&close)? + close.len(), Literal)
        } else if rust && first == '\'' {
            // A lifetime and a character literal share the same introducer.
            // Leave ambiguous snippets in their native foreground.
            return None;
        } else if first == '"' || (first == '\'' && (python || js)) || (js && first == '\x60') {
            let triple = python && (rest.starts_with("\"\"\"") || rest.starts_with("'''"));
            (quoted(rest, &rest[..if triple { 3 } else { 1 }])?, Literal)
        } else if first.is_alphanumeric() || first == '_' || first == '$' {
            let len = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .unwrap_or(rest.len());
            let word = &rest[..len];
            if keywords.binary_search(&word).is_err() {
                at += len;
                continue;
            }
            (len, Keyword)
        } else {
            at += first.len_utf8();
            continue;
        };
        // Each match creates a color tag and up to two literal arguments.
        if spans.len() == 256 {
            return None;
        }
        spans.push((at..at + len, role));
        at += len;
    }
    Some(spans)
}

#[cfg(test)]
mod tests {
    use super::{Role::*, tokens};

    #[test]
    fn literal_markers_are_not_markup_or_comments() {
        let s = "def måle(x):\n    return \"# **<b>**\" # for\n";
        let spans: Vec<_> = tokens("Python", s)
            .unwrap()
            .into_iter()
            .map(|(span, role)| (&s[span], role))
            .collect();
        assert_eq!(
            spans,
            [
                ("def", Keyword),
                ("return", Keyword),
                ("\"# **<b>**\"", Literal),
                ("# for", Comment)
            ]
        );
    }

    #[test]
    fn rust_raw_strings_and_nested_comments_stay_whole() {
        let s = "let x = r##\"a\"# // \"##; /* fn /*let*/ ok */";
        let spans: Vec<_> = tokens("Rust", s)
            .unwrap()
            .into_iter()
            .map(|(span, role)| (&s[span], role))
            .collect();
        assert_eq!(
            spans,
            [
                ("let", Keyword),
                ("r##\"a\"# // \"##", Literal),
                ("/* fn /*let*/ ok */", Comment)
            ]
        );
    }

    #[test]
    fn avoid_partial_highlights_in_dense_or_long_input() {
        assert!(tokens("JSON", &"true ".repeat(257)).is_none());
        assert!(tokens("Python", &format!("#{}", "ø".repeat(8192))).is_none());
        assert_eq!(tokens("JSON", "[true, false, null]").unwrap().len(), 3);
        assert_eq!(
            tokens("JavaScript", "const before = true; // return")
                .unwrap()
                .len(),
            3
        );
        assert_eq!(
            tokens("TypeScript", "const $return = 'null';")
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn keep_unknown_or_incomplete_constructs_plain() {
        for (language, source) in [
            ("Python", "'''oops"),
            ("Rust", "/*"),
            ("Text", "if true"),
            ("JSON", "\""),
        ] {
            assert!(tokens(language, source).is_none());
        }
    }
}
