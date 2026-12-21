mod ink;
mod spans;
mod tokens;

use slint::{Color, SharedString, StyledText};
use tokens::Role;

pub(super) fn color_code(
    language: SharedString,
    source: SharedString,
    text: Color,
    surface: Color,
    keyword: Color,
    literal: Color,
    comment: Color,
) -> StyledText {
    let Some(ranges) = tokens::tokens(&language, &source) else {
        return StyledText::default();
    };
    if ranges.is_empty() {
        return StyledText::default();
    }
    let [keyword, literal, comment] =
        [keyword, literal, comment].map(|color| ink::source_ink(color, text, surface));
    let colored = ranges.into_iter().filter_map(|(range, role)| {
        let rgb = match role {
            Role::Keyword => keyword,
            Role::Literal => literal,
            Role::Comment => comment,
        }?;
        Some((range, rgb))
    });
    spans::colored_source(&source, colored).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use i_slint_core::styled_text::get_raw_text;
    use std::time::Instant;

    #[test]
    fn source_decoration_preserves_the_literal_or_defers_to_the_native_input() {
        let theme = clarp_core::reading_theme::theme("studio-light");
        let color = |role: &str| crate::view::color(theme[role].as_str().unwrap()).unwrap();
        let [text, surface, keyword, literal, comment] =
            ["text", "sunken", "warning", "success", "mutedText"].map(color);
        for (name, language, snippet, decorated) in [
            (
                "typical",
                "Python",
                "def måle(rows):\n    # **literal**\n    return \"<b>\"\n".to_owned(),
                true,
            ),
            (
                "many",
                "JSON",
                format!("[{}true]", "null,".repeat(255)),
                true,
            ),
            (
                "dense",
                "JSON",
                format!("[{}true]", "null,".repeat(256)),
                false,
            ),
            ("large", "Python", "return 1\n".repeat(10000), false),
            ("plain", "Text", "def måle(rows):".to_owned(), false),
        ] {
            let source = SharedString::from(snippet.as_str());
            let tag = SharedString::from(language);
            let mut samples = [0u128; 21];
            for elapsed in &mut samples {
                let start = Instant::now();
                let styled = color_code(
                    tag.clone(),
                    source.clone(),
                    text,
                    surface,
                    keyword,
                    literal,
                    comment,
                );
                *elapsed = start.elapsed().as_micros();
                if decorated {
                    assert_eq!(get_raw_text(&styled).as_ref(), snippet.as_str(), "{name}");
                    assert_ne!(styled, StyledText::from_plain_text(&snippet), "{name}");
                } else {
                    assert_eq!(styled, StyledText::default(), "{name}");
                }
                assert_eq!(source.as_str(), snippet, "{name}");
            }
            samples.sort_unstable();
            println!(
                "source decoration {name} bytes={} median_us={} p95_us={}",
                source.len(),
                samples[10],
                samples[19]
            );
        }
    }
}
