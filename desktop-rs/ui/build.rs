#[path = "../i18n/fragments.rs"]
mod fragments;

fn main() {
    // prepare watches the UI directory, fonts and theme catalogs.
    // fragments::catalogs watches the entire i18n directory.
    println!("cargo:rerun-if-changed=../beauty-compiler");
    let ui = std::path::Path::new("../slint-app/ui");
    let tokens = beauty_compiler::generate::prepare(ui);
    // Fluent follows a colour scheme set at runtime from the reading theme.
    // ElementQuery needs the element tree even when the headless checks
    // run on an optimized binary. Ordinary releases still omit the tree.
    let debug = cfg!(feature = "e2e") || std::env::var("PROFILE").is_ok_and(|p| p == "debug");
    // Translations (docs/i18n.md): `@tr("English")` keyed by its English
    // alone, as Rust's `tr!` is, from desktop-rs/i18n/<lang>/LC_MESSAGES/clarp-slint.po.
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles)
        .with_library_paths(std::collections::HashMap::from([("beauty".into(), tokens)]))
        .with_debug_info(debug)
        .with_bundled_translations(fragments::catalogs())
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    // compile_with_config watches even the catalogs and tokens.slint we just
    // wrote. Their mtimes postdate Cargo's build start, making every build
    // dirty. Keep Slint's source and resource dependencies outside OUT_DIR.
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let generated = out.join("app.rs");
    let entry = std::path::absolute(ui.join("app.slint")).unwrap();
    let inputs = slint_build::compile_with_output_path(entry, &generated, config)
        .expect("app.slint compiles");
    for path in inputs {
        if !path.starts_with(&out) {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
    // Match slint-build's Cargo integration for compiler settings.
    for setting in [
        "SLINT_STYLE",
        "SLINT_FONT_SIZES",
        "SLINT_SCALE_FACTOR",
        "SLINT_ASSET_SECTION",
        "SLINT_EMBED_RESOURCES",
        "SLINT_EMIT_DEBUG_INFO",
        "SLINT_LIVE_PREVIEW",
        "SLINT_BUNDLE_TRANSLATIONS",
        "SLINT_ENABLE_EXPERIMENTAL_FEATURES",
    ] {
        println!("cargo:rerun-if-env-changed={setting}");
    }
    println!("cargo:rustc-env=SLINT_INCLUDE_GENERATED={}", generated.display());
}
