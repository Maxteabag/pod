//! What nobody sees who reads a text and decides about it.
use crate::{DlpRule, Rules};
use regex::Regex;
use std::ops::Range;
use std::sync::OnceLock;

pub(crate) fn rules() -> &'static [DlpRule] {
    static RULES: Rules = OnceLock::new();
    RULES.get_or_init(|| {
        // A sign that stands over the number behind it has a form of its own.
        let unseen = r"[\p{Default_Ignorable_Code_Point}\p{Cf}\p{Cc}\p{Co}\p{Zl}\p{Zp}--\p{Prepended_Concatenation_Mark}\t\n\r]+";
        DlpRule::new(unseen, "", is_hidden).into_iter().collect()
    })
}

/// Pictures that are made of several characters, and the words of some scripts, are written with
/// one or two of these beside what is seen of them.
fn is_hidden(text: &str, found: Range<usize>) -> Result<(), usize> {
    static WRITTEN: OnceLock<Option<Regex>> = OnceLock::new();
    let written = WRITTEN.get_or_init(|| Regex::new(r"^[\p{M}\p{Lo}\u{200C}\u{200D}]{1,2}$").ok());
    let is_other = |ch: char| !ch.is_ascii();
    let beside = text[..found.start].ends_with(is_other) || text[found.end..].starts_with(is_other);
    let is_written = |written: &Regex| written.is_match(&text[found.clone()]);
    match beside && written.as_ref().is_some_and(is_written) {
        true => Err(found.end),
        false => Ok(()),
    }
}
