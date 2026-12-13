//! Extract vertical ink bounds from the exact imported outlines at build
//! time. A label changing from “Rooms” to “Reports” can acquire a descender
//! without changing its line height.
use crate::generate::BUNDLED_FAMILIES;
use std::{collections::BTreeMap, fmt::Write, fs, path::Path};

/// Dense Latin table, including Extended A and B. No font files are parsed
/// when a view opens. Shaped and fallback runs keep the renderer's placement.
const END: u32 = 0x250;

fn bounds(data: &[u8], file: &str) -> (u16, String) {
    let face = ttf_parser::Face::parse(data, 0)
        .unwrap_or_else(|e| panic!("{file} · unreadable font contours: {e}"));
    let mut table = String::from("&[");
    for cp in 0..END {
        let ink = char::from_u32(cp)
            .and_then(|c| face.glyph_index(c))
            .and_then(|glyph| face.glyph_bounding_box(glyph));
        let (low, high) = ink.map_or((0, 0), |r| (r.y_min, r.y_max));
        assert!(
            !(33..=126).contains(&cp) || low < high,
            "{file} · missing ink for printable character U+{cp:04X}"
        );
        write!(table, "[{low},{high}],").unwrap();
    }
    table.push(']');
    (
        face.weight().to_number(),
        format!("units: {}., bounds: {table}", face.units_per_em()),
    )
}

pub(super) fn generate(ui: &Path, entry: &str, out: &Path) {
    let mut faces = BTreeMap::new();
    for file in entry.lines().filter_map(|line| {
        line.trim()
            .strip_prefix("import \"../../assets/fonts/")?
            .strip_suffix("\";")
    }) {
        let family = BUNDLED_FAMILIES
            .iter()
            .find(|(name, _)| file.starts_with(&format!("{}-", name.replace(' ', ""))))
            .unwrap_or_else(|| panic!("{file} · no registered family"))
            .0;
        assert!(!file.contains(['/', '\\']), "invalid font filename {file}");
        let path = ui.join("../../assets/fonts").join(file);
        println!("cargo:rerun-if-changed={}", path.display());
        let bytes = fs::read(&path).unwrap_or_else(|e| panic!("{} · {e}", path.display()));
        let (weight, table) = bounds(&bytes, file);
        assert!(
            faces.insert((family, weight), table).is_none(),
            "{file} · duplicate face at weight {weight}"
        );
    }
    let mut code = String::from("static FACES: &[Face] = &[\n");
    for ((family, weight), table) in faces {
        writeln!(
            code,
            "Face {{ family: {family:?}, weight: {weight}, {table} }},"
        )
        .unwrap();
    }
    code.push_str("];\n");
    fs::write(out.join("label_ink.rs"), code).expect("write compiled label metrics");
}
