use org_core::sha256_hex;

/// The slug every name without an ASCII letter or digit had before: any number of groups met in it.
pub(crate) const SHARED_FALLBACK: &str = "group";

/// The slug of a group an identity provider names. Access is granted by slug, so two groups must
/// not get the same one merely because neither name has an ASCII letter or digit.
pub(crate) fn group_slug(name: &str) -> String {
    let name = name.trim();
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let slug = out.trim_end_matches('-');
    if slug.is_empty() {
        format!("{SHARED_FALLBACK}-{}", &sha256_hex(name.as_bytes())[..12])
    } else {
        slug.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_without_ascii_letters_keep_apart() {
        assert_eq!(group_slug("  Sales & Marketing! "), "sales-marketing");
        assert_eq!(group_slug("Group"), "group");
        let (one, other) = (
            group_slug("\u{7ba1}\u{7406}"),
            group_slug("\u{55b6}\u{696d}"),
        );
        assert!(one.starts_with("group-") && other.starts_with("group-"));
        assert_ne!(one, other);
        assert_eq!(one, group_slug(" \u{7ba1}\u{7406} "));
    }
}
