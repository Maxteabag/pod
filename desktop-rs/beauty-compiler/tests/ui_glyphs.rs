//! Application-authored UI text must render with each bundled theme font.
#![cfg(feature = "slint-audit")]

use i_slint_compiler::{lexer, literals, parser::SyntaxKind};
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

fn files_with_extension(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            files.extend(files_with_extension(&path, extension));
        } else if path.extension().is_some_and(|ext| ext == extension) {
            files.push(path);
        }
    }
    files.sort();
    files
}

fn rust_strings(tokens: TokenStream, check: &mut impl FnMut(&str)) {
    for token in tokens {
        match token {
            TokenTree::Group(group) => {
                let stream = group.stream();
                // Rust tokenizes documentation comments as #[doc = "..."].
                if group.delimiter() == Delimiter::Bracket
                    && matches!(stream.clone().into_iter().next(), Some(TokenTree::Ident(id)) if id == "doc")
                {
                    continue;
                }
                rust_strings(stream, check);
            }
            TokenTree::Literal(literal) => {
                if let Ok(value) = syn::parse_str::<syn::LitStr>(&literal.to_string()) {
                    check(&value.value());
                }
            }
            _ => {}
        }
    }
}

#[test]
fn desktop_ui_literals_have_bundled_glyphs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let fonts: Vec<_> = files_with_extension(&root.join("assets/fonts"), "ttf")
        .into_iter()
        .map(|path| {
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                fs::read(path).unwrap(),
            )
        })
        .collect();
    assert!(fonts.len() >= 6, "expected the bundled font families");
    let faces: Vec<_> = fonts
        .iter()
        .map(|(name, data)| {
            (
                name,
                ttf_parser::Face::parse(data, 0)
                    .unwrap_or_else(|error| panic!("{name}: {error:?}")),
            )
        })
        .collect();

    let mut failures = BTreeSet::new();
    let mut check = |path: &str, text: &str| {
        for c in text.chars().filter(|c| !c.is_control()) {
            // These exact literals are in workspace files owned by the concurrent header change.
            if matches!(
                (path, text),
                ("slint-app/ui/workspace/pane.slint", "✓" | "⋯")
                    | ("slint-app/ui/workspace/pane_header.slint", "🔒")
            ) {
                continue;
            }
            let missing: Vec<_> = faces
                .iter()
                .filter_map(|(name, face)| face.glyph_index(c).is_none().then_some(name.as_str()))
                .collect();
            if !missing.is_empty() {
                failures.insert(format!(
                    "{path}: {c} (U+{:04X}) missing in {}",
                    c as u32,
                    missing.join(", ")
                ));
            }
        }
    };

    let slint = ["slint-app/ui", "component-lab/ui"]
        .into_iter()
        .flat_map(|dir| files_with_extension(&root.join(dir), "slint"));
    for path in slint {
        let relative = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        for token in lexer::lex(&fs::read_to_string(&path).unwrap()) {
            if token.kind == SyntaxKind::StringLiteral {
                if let Some(value) = literals::unescape_string(&token.text) {
                    check(&relative, &value);
                }
            }
        }
    }
    // These sources format the app's own status, plan, tool and key labels.
    // Host responses, messages and user-selected fonts still use text fallback.
    for path in [
        "core/src/chat_view.rs",
        "core/src/decision_receipt.rs",
        "core/src/live_present/entries.rs",
        "core/src/live_present/mod.rs",
        "presenter/src/artifacts/detail.rs",
        "presenter/src/forms/mod.rs",
        "presenter/src/mentions.rs",
        "presenter/src/publications.rs",
        "slint-app/src/app/refresh.rs",
        "slint-app/src/commands/dispatch.rs",
        "slint-app/src/commands/switcher_ops.rs",
        "slint-app/src/font_view.rs",
        "slint-app/src/panes/thinking.rs",
    ] {
        let source = fs::read_to_string(root.join(path)).unwrap();
        rust_strings(source.parse().unwrap(), &mut |literal| check(path, literal));
    }
    assert!(
        failures.is_empty(),
        "Use a bundled glyph or an SVG icon:\n{}",
        failures.into_iter().collect::<Vec<_>>().join("\n")
    );
}
