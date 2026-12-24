//! The computer names its modules in English; the app shows them in its own
//! language. In a process of its own: it changes the language.

use clarp_presenter::module_words::known;

/// The quoted text right after each `after` in `source`.
fn quoted<'a>(source: &'a str, after: &str) -> Vec<&'a str> {
    source
        .split(after)
        .skip(1)
        .filter_map(|rest| rest.trim_start().strip_prefix('"')?.split('"').next())
        .collect()
}

#[test]
fn every_module_text_of_this_computer_has_a_translation() {
    let packages = include_str!("../../../server-rs/crates/clarp-host/src/features/packages.rs");
    let goals =
        include_str!("../../../server-rs/crates/clarp-host/src/features/goals/module_janitor.rs");
    let mut texts = Vec::new();
    for source in [packages, goals] {
        texts.extend(quoted(source, " name: "));
        texts.extend(quoted(source, " description: "));
    }
    for surface in packages.split("surface(").skip(1) {
        // surface("place", "title", "description")
        let parts: Vec<&str> = surface.split('"').collect();
        if parts.len() > 5 {
            texts.extend([parts[3], parts[5]]);
        }
    }
    assert!(texts.len() > 40, "read {} texts", texts.len());
    clarp_core::i18n::set_current("nb");
    let english: Vec<&str> = texts
        .into_iter()
        .filter(|text| !["Flic", "Oracle", "Pod"].contains(text) && known(text) == *text)
        .collect();
    clarp_core::i18n::set_current("en");
    assert_eq!(english, Vec::<&str>::new());
}

#[test]
fn a_text_the_app_does_not_know_shows_as_sent() {
    assert_eq!(known("My own janitor"), "My own janitor");
}
