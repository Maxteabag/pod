//! Shared by the desktop and component lab. Slint re-evaluates this pure
//! binding when the label, type or scale changes. No shaping or allocations.
struct Face {
    family: &'static str,
    weight: i32,
    units: f32,
    bounds: &'static [[i16; 2]],
}

include!(concat!(env!("OUT_DIR"), "/label_ink.rs"));

/// Signed vertical correction in logical pixels. The font's y axis points
/// up, Slint's points down. Use Slint's actual baseline in the line box.
pub(super) fn offset(text: &str, family: &str, weight: i32, em: f32, baseline: f32) -> f32 {
    if !em.is_finite() || em <= 0. || !baseline.is_finite() {
        return 0.;
    }
    let Some(face) = FACES
        .iter()
        .filter(|f| f.family == family)
        .min_by_key(|f| f.weight.abs_diff(weight))
    else {
        return 0.;
    };
    let (mut bottom, mut top) = (i16::MAX, i16::MIN);
    for c in text.chars() {
        if matches!(c, ' ' | '\u{a0}' | '\u{202f}') {
            continue;
        }
        let Some(&[low, high]) = face.bounds.get(c as usize) else {
            return 0.;
        };
        if high <= low {
            return 0.;
        }
        bottom = bottom.min(low);
        top = top.max(high);
    }
    if bottom >= top {
        return 0.;
    }
    let center = (f32::from(top) + f32::from(bottom)) * em / (2. * face.units);
    // Punctuation on its own should not cause a large vertical jump.
    (center - baseline).clamp(-0.14 * em, 0.14 * em)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hanging_letters_have_a_different_ink_center() {
        let shift = |s| offset(s, "Figtree", 600, 11., 3.85);
        assert!((shift("Reports") + 1.1).abs() < 0.02);
        assert!(shift("Rooms 3").abs() < 0.02);
        assert!(shift("Healthy") < -1.);
        assert_eq!(shift(""), 0.);
        assert_eq!(shift("a漢"), 0.);
        assert_eq!(shift("a\u{301}"), 0.);
        assert_eq!(offset("Home", "Not bundled", 600, 11., 4.), 0.);
    }

    #[test]
    fn every_compiled_face_has_bounded_linear_metrics() {
        let inventory = include_str!("assets/fonts/SHA256SUMS")
            .lines()
            .filter(|line| !line.starts_with('#') && line.ends_with(".ttf"))
            .count();
        assert_eq!(FACES.len(), inventory);
        for family in ["Lora", "Nunito"] {
            assert!(FACES.iter().any(|f| f.family == family && f.weight == 400));
        }
        for f in FACES {
            let at = |s, em| offset(s, f.family, f.weight, em, 0.35 * em);
            for s in [
                "Éditer",
                "Ag",
                "…",
                "Øverst",
                ".",
                "OK",
                "Show keyboard hints",
            ] {
                let a = at(s, 10.);
                assert!((at(s, 15.) - 1.5 * a).abs() < 0.001);
                assert!(a.abs() <= 1.401);
            }
        }
    }
}
