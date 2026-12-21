//! The parser only sees generated color tags. Source fragments are literal
//! arguments, including backticks, angle brackets and private-use characters.
use beauty_compiler::color::Rgb;
use i_slint_core::styled_text::{get_raw_text, parse_markdown};
use slint::StyledText;
use std::{fmt::Write, ops::Range};

// Slint's marker for an interpolated StyledText argument.
const ARG: char = '\u{e541}';

pub(super) fn colored_source(
    code: &str,
    spans: impl IntoIterator<Item = (Range<usize>, Rgb)>,
) -> Option<StyledText> {
    let mut format = String::new();
    let mut args = Vec::new();
    let mut cursor = 0;
    for (span, [r, g, b]) in spans {
        let plain = code.get(cursor..span.start)?;
        if !plain.is_empty() {
            format.push(ARG);
            args.push(StyledText::from_plain_text(plain));
        }
        let literal = code.get(span.clone())?;
        if literal.is_empty() {
            return None;
        }
        write!(
            format,
            r##"<font color="#{r:02x}{g:02x}{b:02x}">{ARG}</font>"##
        )
        .ok()?;
        args.push(StyledText::from_plain_text(literal));
        cursor = span.end;
    }
    if cursor == 0 {
        return None;
    }
    if cursor < code.len() {
        format.push(ARG);
        args.push(StyledText::from_plain_text(&code[cursor..]));
    }
    let styled = parse_markdown(&format, &args);
    (get_raw_text(&styled) == code).then_some(styled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syntax_colors_do_not_parse_source_as_markup() {
        let code = "def måle():\n\tprint(\"</font> **word** [x](y) \u{e541}\")\n\n    return 1\n";
        let start = code.find("return").unwrap();
        let result = colored_source(
            code,
            [(0..3, [99, 130, 42]), (start..start + 6, [4, 60, 180])],
        )
        .unwrap();
        assert_eq!(get_raw_text(&result), code);
        assert_ne!(result, StyledText::from_plain_text(code));
    }

    #[test]
    fn invalid_or_absent_spans_keep_native_text() {
        let rgb = [10, 20, 30];
        assert!(colored_source("å", []).is_none());
        assert!(colored_source("å", [(0..1, rgb)]).is_none());
        assert!(colored_source("abc", [(0..2, rgb), (1..3, rgb)]).is_none());
        assert!(colored_source("abc", [(1..4, rgb)]).is_none());
    }
}
