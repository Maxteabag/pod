//! What is wrong with a theme, in the few kinds a person can act on. The
//! validators answer in measured numbers for the build; an editor shows the
//! kind and the colours or the value it is about.

/// One reason a theme was turned down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Not a JSON or TOML document; the line it stops at, when known.
    Syntax { line: Option<usize> },
    /// These two colours of the document are too close to read.
    Unreadable { ink: String, paper: String },
    /// A value that cannot be used: its names in the document.
    Value { names: Vec<String> },
}

fn is_name(word: &str) -> bool {
    word.len() > 1 && word.starts_with(|c: char| c.is_ascii_lowercase()) && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
}

/// The first document name inside `text` ("accent@0.16/window" is "accent").
fn name_in(text: &str) -> Option<String> {
    text.split(|c: char| c != '.' && !c.is_ascii_alphanumeric()).find(|word| is_name(word)).map(str::to_owned)
}

/// Sorts one of this crate's own refusals.
pub fn fault(error: &str) -> Fault {
    if error.starts_with("JSON ") || error.starts_with("TOML ") {
        let line = error.split("line ").nth(1).and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok());
        return Fault::Syntax { line };
    }
    // "theme ‘moss’ · …" from the whole check, then "moss: ink on paper (…)
    // is Lc …" from the readability gate.
    let error = error.split_once(" \u{b7} ").map_or(error, |(_, rest)| rest);
    let said = error.split_once(": ").filter(|(id, _)| !id.contains(' ')).map_or(error, |(_, rest)| rest);
    let measured = ["WCAG", " is Lc ", ":1, needs"].iter().any(|mark| said.contains(mark));
    if measured
        && let Some((ink, rest)) = said.split_once(" on ")
        && let Some(ink) = ink.split('(').next().and_then(|names| names.split_whitespace().filter_map(name_in).next_back())
        && let Some(paper) = name_in(rest)
    {
        return Fault::Unreadable { ink, paper };
    }
    let mut words = said.split_whitespace();
    let mut names: Vec<String> = Vec::new();
    while let Some(word) = words.next() {
        if is_name(word) && !matches!(word, "borderless" | "role" | "measure" | "body" | "passive" | "the" | "expected") {
            names.push(word.to_owned());
            if words.next() == Some("and")
                && let Some(second) = words.next().and_then(name_in)
            {
                names.push(second);
            }
            break;
        }
    }
    Fault::Value { names }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_validators_refusals_name_what_to_change() {
        let catalog: Vec<crate::Object> = serde_json::from_str(include_str!("../../core/src/reading_themes.json")).unwrap();
        let mut spec = catalog[0].clone();
        spec["text"] = spec["window"].clone();
        let error = crate::validate(spec).unwrap_err();
        assert!(matches!(fault(&error), Fault::Unreadable { ink, .. } if ink == "text"), "{error}");
        let error = crate::parse("{\n\"id\": 1,\n").unwrap_err();
        assert!(matches!(fault(&error), Fault::Syntax { line: Some(_) }), "{error}");
        assert_eq!(fault("fontPixelSize must be 15..=18"), Fault::Value { names: vec!["fontPixelSize".into()] });
        assert_eq!(
            fault("danger and warning are 12.000° apart in OKLCH, separate chromatic status hues by at least 30°"),
            Fault::Value { names: vec!["danger".into(), "warning".into()] }
        );
        assert_eq!(
            fault("moss: accent on accent@0.16/window (#112233 on #112244) is Lc 12.0 / 1.20:1, signal needs Lc 60 / 4.5:1"),
            Fault::Unreadable { ink: "accent".into(), paper: "accent".into() }
        );
    }
}
