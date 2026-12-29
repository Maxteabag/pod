//! The two build scripts have different OUT_DIRs. Emit only validated values
//! there. The compiler never edits a checked-out Slint or Rust source file.
use crate::{Object, Verified, validate};
use std::{collections::HashSet, fmt::Write, fs, path::Path};

/// Embedded faces available before asynchronous OS discovery. File and
/// Studio documents may still request arbitrary installed font families.
pub const BUNDLED_FAMILIES: &[(&str, bool)] = &[
    ("Figtree", false),
    ("Space Grotesk", false),
    ("Lora", false),
    ("Nunito", false),
    ("IBM Plex Mono", true),
    ("Paper Mono", true),
    ("Atkinson Hyperlegible Next", false),
];

pub fn catalog(root: &Path) -> Vec<Verified> {
    let mut ids = HashSet::new();
    let mut themes = Vec::new();
    let mut errors = Vec::new();
    for name in ["reading_themes.json", "personalities.json"] {
        let path = root.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        let source =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let entries: Vec<Object> =
            serde_json::from_str(&source).unwrap_or_else(|e| panic!("{name}: {e}"));
        for (index, spec) in entries.into_iter().enumerate() {
            match validate(spec) {
                Ok(theme) => {
                    let id = theme.spec["id"].as_str().unwrap();
                    if !ids.insert(id.to_owned()) || matches!(id, "custom" | "omarchy") {
                        errors.push(format!("{name}[{index}] duplicate or reserved id {id}"));
                    }
                    let family = theme.spec["fontFamilies"][0].as_str().unwrap_or_default();
                    if !BUNDLED_FAMILIES.iter().any(|&(name, _)| name == family) {
                        errors.push(format!(
                            "{name}[{index}] {id} · first reading face {family:?} is not embedded"
                        ));
                    }
                    themes.push(theme);
                }
                Err(e) => errors.push(format!("{name}[{index}] {e}")),
            }
        }
    }
    for id in ["studio-dark", "terminal"] {
        if !ids.contains(id) {
            errors.push(format!("missing verified default {id}"));
        }
    }
    assert!(
        errors.is_empty(),
        "Theme compilation failed\n{}",
        errors.join("\n")
    );
    themes
}

pub fn rust(root: &Path, out: &Path) {
    let themes = catalog(root);
    let data: Vec<_> = themes.iter().map(|t| &t.spec).collect();
    fs::write(out.join("themes.json"), serde_json::to_vec(&data).unwrap()).unwrap();
    let mut code = String::from(
        "use beauty_compiler::grammar::*;\npub fn builtin(id: &str) -> Option<Grammar> { Some(match id {\n",
    );
    for theme in &themes {
        let g = theme.grammar;
        let gradient = match g.backdrop_gradient {
            Some(x) => format!(
                "Some(Gradient {{kind: GradientKind::{:?}, stops: {:?}}})",
                x.kind, x.stops
            ),
            None => "None".to_string(),
        };
        writeln!(code, "{:?} => Grammar {{ material: Material::{:?}, rhythm: Rhythm::{:?}, stream: Stream::{:?}, chrome: Chrome::{:?}, avatar: Avatar::{:?},
            weight: {}, tracking: {:?}, stroke: {}, inset: {}, inner: {}, duration: {}, damping: {:?},
            ratio: {:?}, leading: {:?}, ui_leading: {:?}, target: {},
            panel_chrome: PanelChrome::{:?}, composer_style: ComposerStyle::{:?},
            sidebar_style: SidebarStyle::{:?}, display_face: DisplayFace::{:?},
            texture: Texture::{:?}, surface_opacity: {:?}, backdrop_gradient: {gradient} }},",
            theme.spec["id"].as_str().unwrap(), g.material, g.rhythm, g.stream, g.chrome, g.avatar,
            g.weight, g.tracking, g.stroke, g.inset, g.inner, g.duration, g.damping,
            g.ratio, g.leading, g.ui_leading, g.target, g.panel_chrome, g.composer_style,
            g.sidebar_style, g.display_face, g.texture, g.surface_opacity).unwrap();
    }
    code.push_str("_ => return None,\n}) }\n");
    code.push_str("use beauty_compiler::paint::Paint;\npub fn colors(id: &str) -> Option<Paint> { Some(match id {\n");
    for theme in &themes {
        write!(code, "{:?} => ", theme.spec["id"].as_str().unwrap()).unwrap();
        theme.paint.emit(&mut code);
        code.push_str(",\n");
    }
    code.push_str("_ => return None,\n}) }\n");
    code.push_str("pub fn minimum_opacity(id: &str) -> Option<u8> { Some(match id {\n");
    for theme in &themes {
        writeln!(code, "{:?} => {},", theme.spec["id"].as_str().unwrap(), theme.window_minimum).unwrap();
    }
    code.push_str("_ => return None,\n}) }\n");
    fs::write(out.join("themes.rs"), code).unwrap();
}

pub fn slint(root: &Path, out: &Path) {
    let themes = catalog(root);
    let default = themes
        .iter()
        .find(|t| t.spec["id"] == "studio-dark")
        .unwrap();
    let t = &default.spec;
    let mut code = String::from("export global Defaults {\n");
    for &role in crate::paint::Paint::KEYS {
        let name = role.chars().fold(String::new(), |mut s, c| {
            if c.is_uppercase() {
                s.push('-');
            }
            s.push(c.to_ascii_lowercase());
            s
        });
        let hex = t[role].as_str().unwrap();
        // JSON stores ARGB, Slint stores RGBA.
        let color = if hex.len() == 9 {
            format!("#{}{}", &hex[3..], &hex[1..3])
        } else {
            hex.into()
        };
        writeln!(code, "    out property <color> {name}: {color};").unwrap();
    }
    for (role, [_, r, g, b]) in [
        ("count-surface", default.paint.count_surface),
        ("count-text", default.paint.count_text),
    ] {
        writeln!(
            code,
            "    out property <color> {role}: #{r:02x}{g:02x}{b:02x};"
        )
        .unwrap();
    }
    for (role, diameter) in [
        ("portrait-row", crate::geometry::PORTRAIT_ROW),
        ("portrait-compact", crate::geometry::PORTRAIT_COMPACT),
    ] {
        writeln!(code, "    out property <length> {role}: {diameter}px;").unwrap();
    }
    // Neutral matte and content colours for photographs, video and PDF pages.
    code.push_str(
        r#"
    out property <color> media-black: #000000;
    out property <color> media-white: #ffffff;
    out property <color> media-base: #0e1217;
    out property <color> media-raised: #141a22;
    out property <color> document: #f2efe9;
}
export global Grid {
    out property <length> pixel: 1px;
    out property <physical-length> device: 1phx;
    out property <length> unbounded: 100000px;
"#,
    );
    // Logical grid units for layout extents. Odd glyph sizes and fractional
    // strokes are optical measurements, separate from spacing.
    for units in (1..=42).chain([
        45, 48, 50, 55, 58, 60, 65, 66, 68, 70, 71, 75, 80, 82, 85, 88, 90, 95, 100, 102, 110, 112,
        114, 115, 120, 124, 125, 128, 130, 135, 138, 140, 144, 145, 146, 150, 155, 160, 165, 170,
        172, 175, 180, 190, 195, 200, 205, 210, 215, 220, 222, 230, 240, 245, 260, 270, 275, 280,
        290, 295, 300, 305, 310, 320, 330, 340, 350, 360, 365, 370, 380, 390, 410, 430, 490, 520,
        530, 550, 620, 640, 660, 680, 1000,
    ]) {
        writeln!(code, "    out property <length> u{units}: {}px;", units * 2).unwrap();
    }
    for size in [
        "0.5", "0.6", "0.65", "0.7", "0.8", "0.9", "1.2", "1.5", "2.5", "3", "5", "5.5", "7", "9",
        "11", "13", "15", "17", "19", "21", "27", "29", "37", "41", "135", "355",
    ] {
        writeln!(
            code,
            "    out property <length> optical{}: {size}px;",
            size.replace('.', "_")
        )
        .unwrap();
    }
    code.push_str("}\nexport global Space {\n");
    for (i, name) in [
        "pin", "tight", "small", "normal", "room", "medium", "gutter", "large", "inset", "section",
        "wide", "panel", "broad", "stack", "outer", "page",
    ]
    .iter()
    .enumerate()
    {
        writeln!(code, "    out property <length> {name}: {}px;", (i + 1) * 2).unwrap();
    }
    code.push_str("}\n");
    fs::write(out.join("tokens.slint"), code).unwrap();
}

#[cfg(feature = "slint-audit")]
pub fn prepare(ui: &Path) -> std::path::PathBuf {
    crate::purity::audit(ui);
    let entry = fs::read_to_string(ui.join("theme.slint")).expect("shared typography");
    for &(family, _) in BUNDLED_FAMILIES {
        let stem = family.replace(' ', "");
        let import = format!("import \"../../assets/fonts/{stem}-Regular.ttf\";");
        assert!(
            entry.lines().any(|l| l.trim() == import),
            "theme.slint needs an embedded face for {family}"
        );
    }
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    crate::label_ink::generate(ui, &entry, &out);
    slint(Path::new("../core/src"), &out);
    out
}
