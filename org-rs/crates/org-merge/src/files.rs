//! The files that a text names.
use serde_json::Value;

/// What an organization's file is named with, from the address of its server on.
pub const ADDRESS: &str = "/v1/media/";

/// Every text in a value, at any depth, and the names of its fields as well.
pub fn each_text(value: &Value, see: &mut impl FnMut(&str)) {
    match value {
        Value::String(text) => see(text),
        Value::Array(items) => items.iter().for_each(|item| each_text(item, see)),
        Value::Object(fields) => {
            for (name, value) in fields {
                see(name);
                each_text(value, see);
            }
        }
        _ => {}
    }
}

/// The IDs of the files that a text names, in the order they stand in it. With a server before it
/// an address is that server's, and no file of this organization.
pub fn files_in(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices(ADDRESS).filter_map(|(at, _)| {
        let rest = &text[at + ADDRESS.len()..];
        let of_id = |ch: char| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-';
        let id = &rest[..rest.find(|ch| !of_id(ch)).unwrap_or(rest.len())];
        (!id.is_empty() && !goes_on(&text[..at])).then_some(id)
    })
}

/// Whether an address at the end of this text is the rest of a longer one.
fn goes_on(before: &str) -> bool {
    let of_path = |ch: char| ch.is_alphanumeric() || "_.:-/".contains(ch);
    if before.ends_with(of_path) {
        return true;
    }
    let ends = |ch: char| ch.is_whitespace() || "\"'`<>()[]{}|\\,;".contains(ch);
    let word = &before[before.rfind(ends).map_or(0, |at| at + 1)..];
    word.contains("http://") || word.contains("https://")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_file_is_named_by_its_address_at_this_server() {
        let found = |text| files_in(text).collect::<Vec<_>>();
        assert_eq!(found("/v1/media/med_1"), ["med_1"]);
        let page = "![one](/v1/media/med_1) <img src='/v1/media/med_2?x=1'>, /v1/media/med-3.";
        assert_eq!(found(page), ["med_1", "med_2", "med-3"]);
        for none in [
            "",
            "/v1/media/",
            "/v1/media/{id}",
            "med_1",
            "https://org-beta.example.test/v1/media/med_1",
            "https://org-beta.example.test/?next=/v1/media/med_1",
            "org-beta/v1/media/med_1",
        ] {
            assert!(found(none).is_empty(), "{none}");
        }
    }

    #[test]
    fn every_text_of_a_value_is_seen() {
        let value = json!({"a": ["b", {"c": "d", "e": [[{"f": null}], 1, true]}], "g": "h"});
        let mut seen = Vec::new();
        each_text(&value, &mut |text| seen.push(text.to_string()));
        assert_eq!(seen, ["a", "b", "c", "d", "e", "f", "g", "h"]);
    }
}
