#[path = "../i18n/fragments.rs"]
mod fragments;

fn main() {
    // Fluent follows a colour scheme set at runtime from the reading theme.
    // ElementQuery needs the element tree even when the headless checks
    // run on an optimized binary. Ordinary releases still omit the tree.
    let debug = cfg!(feature = "e2e") || std::env::var("PROFILE").is_ok_and(|p| p == "debug");
    // Translations (docs/i18n.md): `@tr("English")` keyed by its English
    // alone, as Rust's `tr!` is, from desktop-rs/i18n/<lang>/LC_MESSAGES/clarp-slint.po.
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .with_debug_info(debug)
        .with_bundled_translations(fragments::catalogs())
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", config).expect("app.slint compiles");
}
