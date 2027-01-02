//! What somebody may be called in an organization, and say of themselves, as its server takes it.

use crate::shield::hidden;

/// The most characters of a name.
const NAME_MOST: usize = 80;
/// The most characters of what somebody says of themselves, where its server does not say.
pub const BIO_UNTOLD: usize = 280;

/// A name that somebody chose: one line, of which everything can be seen. `None`: it can be none.
pub fn chosen_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    let fits = !name.is_empty() && name.chars().count() <= NAME_MOST && !name.contains(hidden);
    fits.then(|| name.to_owned())
}

/// What somebody says of themselves in `most` characters, in lines if they like. It may be nothing.
/// `None`: it is too long, or something in it cannot be seen.
pub fn chosen_bio(raw: &str, most: usize) -> Option<String> {
    let bio = raw.replace("\r\n", "\n").trim().to_owned();
    let unseen = |ch: char| hidden(ch) && !matches!(ch, '\n' | '\t');
    let fits = bio.chars().count() <= most && !bio.contains(unseen);
    fits.then_some(bio)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_one_line_that_can_be_seen() {
        assert_eq!(chosen_name("  Alice A. ").as_deref(), Some("Alice A."));
        assert_eq!(
            chosen_name(&"å".repeat(80)).map(|name| name.chars().count()),
            Some(80)
        );
        for wrong in ["", " \n", "Alice\nHost", "Alice\u{202E}", &"a".repeat(81)] {
            assert_eq!(chosen_name(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn what_somebody_says_of_themselves_may_have_lines_and_may_be_nothing() {
        assert_eq!(
            chosen_bio(" One.\r\n\tTwo. ", 10).as_deref(),
            Some("One.\n\tTwo.")
        );
        assert_eq!(chosen_bio("  ", 10).as_deref(), Some(""));
        for most in [BIO_UNTOLD, 2000] {
            let long = chosen_bio(&"å".repeat(most), most);
            assert_eq!(long.map(|bio| bio.chars().count()), Some(most));
            assert_eq!(chosen_bio(&"a".repeat(most + 1), most), None);
        }
        for wrong in ["One.\u{200B}", "One.\rTwo."] {
            assert_eq!(chosen_bio(wrong, 2000), None, "{wrong:?}");
        }
    }
}
